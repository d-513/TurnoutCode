// Choose files of the project's artifacts to go with a message: recent ones first, then the folders; or search.
// OWNER: chat (attachments). The rest of features/artifacts is the Artifacts tab.
import { useMemo, useState, type ReactNode } from "react";
import type { Artifact, ProjectId } from "../../bindings";
import { relativeTime } from "../../lib/format";
import { Button, cx, ErrorLine, Modal, Skeleton } from "../../components/ui";
import { Checkbox, SearchInput } from "../../components/form";
import { IconChevron, IconFolder } from "../../components/icons";
import { useArtifacts } from "../blocks/artifactFiles";
import { byRecent, fileName, folders, KIND_LABEL, search, treeRows } from "../blocks/attach";

/** Below this many files the recent ones would only repeat the tree. */
const RECENT_FROM = 8;
const RECENT = 5;

export function ArtifactPicker({ projectId, open, onClose, onPick }: { projectId: ProjectId; open: boolean; onClose(): void; onPick(paths: string[]): void }) {
  if (!open) return null;
  return <Picker projectId={projectId} onClose={onClose} onPick={onPick} />;
}

function Picker({ projectId, onClose, onPick }: { projectId: ProjectId; onClose(): void; onPick(paths: string[]): void }) {
  const { list, error } = useArtifacts(projectId);
  const [query, setQuery] = useState("");
  const [picked, setPicked] = useState<string[]>([]);
  // Small folders start open, big ones closed. Toggled ones are kept here.
  const [toggled, setToggled] = useState<ReadonlySet<string>>(new Set());
  const files = useMemo(() => list?.files ?? [], [list]);
  const open = useMemo(() => {
    const start = files.length <= 30 ? folders(files) : new Set<string>();
    return new Set([...start, ...toggled].filter((f) => start.has(f) !== toggled.has(f)));
  }, [files, toggled]);

  const found = useMemo(() => search(files, query), [files, query]);
  const recent = useMemo(() => (files.length >= RECENT_FROM ? byRecent(files).slice(0, RECENT) : []), [files]);
  const rows = useMemo(() => treeRows(files, open), [files, open]);

  const toggle = (path: string) => setPicked((p) => (p.includes(path) ? p.filter((x) => x !== path) : [...p, path]));
  const done = (paths = picked) => {
    if (!paths.length) return;
    onPick(paths);
    onClose();
  };
  const row = (f: Artifact, depth = 0, key = f.path) => (
    <FileRow key={key} file={f} depth={depth} picked={picked.includes(f.path)} onToggle={() => toggle(f.path)} onChoose={() => done([...new Set([...picked, f.path])])} />
  );

  return (
    <Modal
      title="Attach from artifacts"
      description="The project's shared folder: every agent on every node can read these."
      size="lg"
      onClose={onClose}
      footer={
        <>
          <span className="mr-auto text-xs text-muted tabular-nums">{picked.length ? `${picked.length} selected` : null}</span>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" disabled={!picked.length} onClick={() => done()}>
            Attach
          </Button>
        </>
      }
    >
      <SearchInput
        aria-label="Search artifacts"
        placeholder="Search by name or title"
        value={query}
        onValue={setQuery}
        onKeyDown={(e) => {
          if (e.key === "Enter" && found.length === 1) {
            e.preventDefault();
            done([...new Set([...picked, found[0].path])]);
          }
        }}
      />
      {/* Only the list scrolls: the search stays in reach. */}
      <div className="-mx-2 mt-3 h-[min(calc(var(--app-h,100dvh)*0.55),30rem)] overflow-y-auto overscroll-contain px-2">
        {error && !list ? (
          <ErrorLine error={error} />
        ) : !list ? (
          <div aria-busy="true" aria-label="Loading artifacts…" className="flex flex-col gap-2 pt-1">
            {[0, 1, 2].map((i) => (
              <Skeleton key={i} className="h-7 w-full" />
            ))}
          </div>
        ) : !files.length ? (
          <p className="py-6 text-sm text-pretty text-muted">
            No artifacts yet. Agents keep plans, notes and reports here, and files you attach from your computer land in{" "}
            <span className="font-mono text-[13px]">uploads/</span>.
          </p>
        ) : query.trim() ? (
          found.length ? (
            <Section label="Found">{found.map((f) => row(f))}</Section>
          ) : (
            <p className="py-6 text-sm text-muted">Nothing matches “{query.trim()}”.</p>
          )
        ) : (
          <>
            {recent.length ? <Section label="Recent">{recent.map((f) => row(f, 0, `recent:${f.path}`))}</Section> : null}
            <Section label={recent.length ? "All files" : undefined}>
              {rows.map((r) =>
                r.file ? (
                  row(r.file, r.depth)
                ) : (
                  <li key={`dir:${r.path}`}>
                    <button
                      type="button"
                      aria-expanded={r.open}
                      onClick={() => setToggled((t) => new Set(t.has(r.path) ? [...t].filter((x) => x !== r.path) : [...t, r.path]))}
                      style={{ paddingLeft: `${r.depth * 1.25 + 0.5}rem` }}
                      className="flex h-9 w-full items-center gap-2 rounded-md pr-2 text-left text-sm text-fg hover:bg-fg/[0.04] pointer-coarse:h-11"
                    >
                      <IconChevron size={11} className={cx("shrink-0 text-faint transition-transform duration-150", r.open && "rotate-90")} />
                      <IconFolder size={14} className="shrink-0 text-faint" />
                      <span className="min-w-0 truncate font-mono text-[13px]">{r.name}</span>
                      <span className="ml-auto shrink-0 text-xs text-faint tabular-nums">{r.count}</span>
                    </button>
                  </li>
                ),
              )}
            </Section>
          </>
        )}
      </div>
    </Modal>
  );
}

function Section({ label, children }: { label?: string; children: ReactNode }) {
  return (
    <section className="mb-3 last:mb-0">
      {label ? <h3 className="mb-1 px-2 text-xs font-medium text-faint">{label}</h3> : null}
      <ul aria-label={label ?? "Files"}>{children}</ul>
    </section>
  );
}

function FileRow({ file: f, depth, picked, onToggle, onChoose }: { file: Artifact; depth: number; picked: boolean; onToggle(): void; onChoose(): void }) {
  return (
    <li>
      <label
        onDoubleClick={(e) => {
          e.preventDefault();
          onChoose();
        }}
        style={{ paddingLeft: `${depth * 1.25 + 0.5}rem` }}
        className={cx("flex h-9 cursor-pointer items-center gap-2.5 rounded-md pr-2 hover:bg-fg/[0.04] pointer-coarse:h-11", picked && "bg-fg/[0.04]")}
      >
        <Checkbox checked={picked} onValue={onToggle} aria-label={f.path} />
        <span className="flex min-w-0 flex-1 items-baseline gap-2">
          <span className="min-w-0 shrink-0 truncate font-mono text-[13px] text-fg" title={f.path}>
            {depth ? fileName(f.path) : f.path}
          </span>
          {f.title ? <span className="min-w-0 truncate text-sm text-muted">{f.title}</span> : null}
        </span>
        {f.kind === "plan" ? <span className="shrink-0 text-xs font-medium text-fg">Plan</span> : <span className="shrink-0 text-xs text-faint max-sm:hidden">{KIND_LABEL[f.kind]}</span>}
        <span className="w-16 shrink-0 text-right text-xs text-faint tabular-nums max-sm:hidden">{relativeTime(f.updated_at)}</span>
      </label>
    </li>
  );
}
