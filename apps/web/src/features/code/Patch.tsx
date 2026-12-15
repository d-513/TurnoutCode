// Unified diffs to read through: one patch, or every uncommitted file under each other.
import { memo, useMemo, useState, type ReactNode } from "react";
import type { CodeDiff, FileDiff } from "../../bindings";
import { Button, cx } from "../../components/ui";
import { IconChevron } from "../../components/icons";
import { highlight, type Token } from "./highlight";
import { parsePatch, type DiffRow } from "./parsePatch";
import { FileIcon } from "./FileIcon";
import { ChangeMark, CopyIcon, DiffStat, plural } from "./parts";

/** A file with more changed lines than this starts collapsed. */
const LARGE = 400;
/** So do the files after this many changed lines in total. */
const BUDGET = 2000;

const TOKEN: Record<NonNullable<Token["kind"]>, string> = {
  comment: "text-[var(--syntax-comment)]",
  string: "text-[var(--syntax-string)]",
  number: "text-[var(--syntax-number)]",
  keyword: "text-[var(--syntax-keyword)]",
};

/** Colour each side of a hunk as one text, so that comments and strings over several lines work. */
function paint(path: string, rows: DiffRow[]): Token[][] {
  const out: Token[][] = rows.map((r) => [{ text: r.text }]);
  const side = (kinds: string, into: DiffRow["kind"][]) => {
    let at: number[] = [];
    const flush = () => {
      if (at.length) {
        let line = 0;
        const lines: Token[][] = at.map(() => []);
        for (const t of highlight(path, at.map((i) => rows[i].text).join("\n"))) {
          t.text.split("\n").forEach((text, n) => {
            if (n) line++;
            if (text) lines[line].push({ text, kind: t.kind });
          });
        }
        at.forEach((i, n) => {
          if (into.includes(rows[i].kind)) out[i] = lines[n];
        });
      }
      at = [];
    };
    rows.forEach((r, i) => {
      if (r.kind === "hunk") flush();
      else if (kinds.includes(r.kind)) at.push(i);
    });
    flush();
  };
  side("ctx del", ["del"]);
  side("ctx add", ["ctx", "add"]);
  return out;
}

export const Patch = memo(function Patch({ patch, path = "" }: { patch: string; path?: string }) {
  const rows = useMemo(() => parsePatch(patch), [patch]);
  const painted = useMemo(() => paint(path, rows), [path, rows]);
  const num = "w-10 shrink-0 pr-2 text-right text-[var(--code-number)] select-none md:w-12";
  return (
    <div className="code-text" data-testid="patch">
      {rows.map((r, i) =>
        r.kind === "hunk" ? (
          <div key={i} className={cx("truncate bg-fg/[0.04] px-3 font-sans text-xs/[24px] tracking-normal text-faint", i > 0 && "mt-1")}>
            {hunkLabel(r.text)}
          </div>
        ) : (
          <div key={i} className={cx("flex", r.kind === "add" ? "bg-ok/10" : r.kind === "del" ? "bg-err/[0.09]" : r.kind === "note" && "text-faint")}>
            <span className={cx(num, "max-md:hidden")}>{r.old}</span>
            {/* Phones have room for one number: the new line, or the old one if it was removed. */}
            <span className={num}>
              {r.new}
              {r.kind === "del" ? <span className="md:hidden">{r.old}</span> : null}
            </span>
            <span aria-hidden className={cx("w-4 shrink-0 select-none", r.kind === "add" ? "text-ok" : "text-err")}>
              {r.kind === "add" ? "+" : r.kind === "del" ? "−" : ""}
            </span>
            <span className="min-w-0 flex-1 pr-3 [overflow-wrap:anywhere] whitespace-pre-wrap">
              {painted[i].length ? painted[i].map((t, n) => (t.kind ? <span key={n} className={TOKEN[t.kind]}>{t.text}</span> : t.text)) : " "}
            </span>
          </div>
        ),
      )}
    </div>
  );
});

/** `@@ -12,4 +12,6 @@ fn main` → `Line 12, fn main`. */
function hunkLabel(text: string): string {
  const m = /^@@ -\d+(?:,\d+)? \+(\d+)(?:,\d+)? @@ ?(.*)$/.exec(text);
  if (!m) return text;
  return m[2].trim() ? `Line ${m[1]}, ${m[2].trim()}` : `Line ${m[1]}`;
}

/** Why a file has no lines to show, or `null`. */
export function noPatchReason(f: FileDiff): string | null {
  if (f.status === "env") return "Synced between your nodes but not in Git. Its contents are never shown here.";
  if (f.binary) return "Binary file";
  if (f.patch) return null;
  if (f.status === "renamed" && !f.added && !f.deleted) return "Renamed without changes";
  return f.patch === "" ? "No line changes" : "This change is too large to show.";
}

export function PatchList({ diff, children, onOpen }: { diff: CodeDiff; children?: ReactNode; onOpen?: (f: FileDiff) => void }) {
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
  const sum = (k: "added" | "deleted") => diff.files.reduce((n, f) => n + f[k], 0);

  return (
    <>
      <div className="flex h-9 shrink-0 items-center gap-2 px-4 text-xs text-muted">
        <span>{plural(diff.files.filter((f) => f.status !== "env").length, "file")} changed</span>
        <DiffStat added={sum("added")} deleted={sum("deleted")} />
        <span className="ml-auto flex items-center gap-1">
          {children}
          {diff.files.length > 1 ? (
            <Button size="xs" variant="ghost" onClick={() => setToggled(Object.fromEntries(diff.files.map((f) => [f.path, !anyOpen])))}>
              {anyOpen ? "Collapse all" : "Expand all"}
            </Button>
          ) : null}
        </span>
      </div>
      <ul className="border-b border-line">
        {diff.files.map((f, i) => (
          <FileSection key={f.path} file={f} open={isOpen(i)} onOpen={onOpen && (() => onOpen(f))} onToggle={() => setToggled((t) => ({ ...t, [f.path]: !isOpen(i) }))} />
        ))}
      </ul>
      {diff.truncated ? <p className="px-4 py-3 text-xs text-warn">There are more files than can be shown here.</p> : null}
    </>
  );
}

function FileSection({ file: f, open, onOpen, onToggle }: { file: FileDiff; open: boolean; onOpen?: () => void; onToggle: () => void }) {
  const reason = noPatchReason(f);
  const large = !reason && f.added + f.deleted > LARGE;
  const at = f.path.lastIndexOf("/") + 1;
  return (
    <li className="border-t border-line">
      <div className={cx("group/file sticky top-0 z-10 flex h-7 items-center gap-1 bg-surface pr-2 hover:bg-hover pointer-coarse:h-10", open && "shadow-[0_1px_0_var(--color-line)]")}>
        <button
          type="button"
          aria-expanded={open}
          aria-label={`${f.path}, ${open ? "collapse" : "expand"}`}
          title={f.path}
          onClick={onToggle}
          className="flex h-full min-w-0 flex-1 items-center gap-2 pl-3 text-left text-sm focus-visible:shadow-[inset_0_0_0_1px_var(--color-fg)]"
        >
          <IconChevron size={12} strokeWidth={2} className={cx("shrink-0 text-faint", open && "rotate-90")} />
          <FileIcon path={f.path} />
          <span className="min-w-0 shrink-0 truncate text-fg max-md:shrink">{f.path.slice(at)}</span>
          <span className="min-w-0 truncate text-xs text-faint">{f.old_path && f.old_path !== f.path ? `from ${f.old_path}` : f.path.slice(0, Math.max(0, at - 1))}</span>
          {large && !open ? <span className="shrink-0 text-xs text-faint">Large change</span> : null}
          <ChangeMark change={f.status} className="ml-auto w-4" />
        </button>
        <CopyIcon text={f.path} label="Copy path" className="opacity-0 group-hover/file:opacity-100 focus-visible:opacity-100 max-sm:hidden" />
        {onOpen ? (
          <Button size="xs" variant="ghost" onClick={onOpen} aria-label={`Open ${f.path}`} className="opacity-0 group-hover/file:opacity-100 focus-visible:opacity-100 pointer-coarse:opacity-100">
            Open
          </Button>
        ) : null}
        {f.added + f.deleted ? <DiffStat added={f.added} deleted={f.deleted} className="pl-1" /> : null}
      </div>
      {open ? reason ? <p className="px-4 py-3 text-sm text-muted">{reason}</p> : <Patch patch={f.patch!} path={f.path} /> : null}
    </li>
  );
}
