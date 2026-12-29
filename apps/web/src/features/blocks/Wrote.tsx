// A stop on the track: the agent wrote or deleted files of the artifacts. One file shows its title and first lines (or
// the picture); several collapse into one quiet line that opens into a list. Pressing one opens it beside the chat.
import { useEffect, useState } from "react";
import type { ProjectId, SessionPayload } from "../../bindings";
import { IconChevron, IconImage } from "../../components/icons";
import { cx } from "../../components/ui";
import { formatSize } from "../artifacts/files";
import { CHEVRON } from "./ToolCall";
import { findArtifact, look, useArtifacts, type Look } from "./artifactFiles";

type Change = Extract<SessionPayload, { type: "artifact" }>;

export function Wrote({ projectId, files, onOpen }: { projectId: ProjectId; files: Change[]; onOpen: (path: string) => void }) {
  const [open, setOpen] = useState(false);
  const verb = files.every((f) => f.deleted) ? "Deleted" : files.some((f) => f.deleted) ? "Changed" : "Wrote";
  if (files.length === 1) {
    const [f] = files;
    return (
      <>
        {verb} <Name path={f.path} deleted={f.deleted} onOpen={onOpen} />
        {f.deleted ? null : <Preview projectId={projectId} path={f.path} onOpen={onOpen} />}
      </>
    );
  }
  const list = (
    <ul className="mt-0.5 mb-0.5">
      {files.map((f) => (
        <li key={f.path} className="flex min-w-0 items-baseline gap-2">
          <Name path={f.path} deleted={f.deleted} onOpen={onOpen} />
          {f.deleted && verb !== "Deleted" ? <span className="shrink-0 text-xs text-faint">Deleted</span> : <Title projectId={projectId} path={f.path} />}
        </li>
      ))}
    </ul>
  );
  if (files.length === 2) {
    return (
      <>
        {verb} {files.length} files of the artifacts
        {list}
      </>
    );
  }
  return (
    <>
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen((o) => !o)}
        className="group/tool -mx-2 inline-flex h-7 max-w-[calc(100%+1rem)] items-center gap-2 rounded-lg px-2 text-left text-[13px] text-muted hover:bg-fg/[0.045] hover:text-fg pointer-coarse:h-11"
      >
        <span className="min-w-0 truncate">
          {verb} {files.length} files of the artifacts
        </span>
        <IconChevron size={11} className={cx(CHEVRON, open && "rotate-90")} />
      </button>
      {open ? list : null}
    </>
  );
}

function Name({ path, deleted, onOpen }: { path: string; deleted: boolean; onOpen: (path: string) => void }) {
  if (deleted) return <span className="min-w-0 truncate font-mono text-[13px] text-muted">{path}</span>;
  return (
    <button
      type="button"
      onClick={() => onOpen(path)}
      className="min-w-0 truncate text-left font-mono text-[13px] text-fg underline-offset-2 hover:underline pointer-coarse:min-h-11"
    >
      {path}
    </button>
  );
}

function Title({ projectId, path }: { projectId: ProjectId; path: string }) {
  const { list } = useArtifacts(projectId);
  const title = findArtifact(list, path)?.title;
  return title ? <span className="min-w-0 truncate text-[13px] text-muted">{title}</span> : null;
}

function useLook(projectId: ProjectId, path: string): Look | null {
  const { list } = useArtifacts(projectId);
  const file = findArtifact(list, path);
  const [seen, setSeen] = useState<{ hash: string; look: Look | null } | null>(null);
  useEffect(() => {
    if (!file) return;
    let live = true;
    void look(projectId, file).then((l) => live && setSeen({ hash: file.hash, look: l }));
    return () => {
      live = false;
    };
  }, [projectId, file]);
  return file && seen?.hash === file.hash ? seen.look : null;
}

function Preview({ projectId, path, onOpen }: { projectId: ProjectId; path: string; onOpen: (path: string) => void }) {
  const { list } = useArtifacts(projectId);
  const file = findArtifact(list, path);
  const shown = useLook(projectId, path);
  const [open, setOpen] = useState(false);
  const title = file?.title ?? (shown && "title" in shown ? shown.title : null);
  if (!shown && !title) return null;
  if (shown && "image" in shown) {
    return (
      <div className="mt-0.5">
        <button
          type="button"
          aria-expanded={open}
          onClick={() => setOpen((o) => !o)}
          className="group/tool -mx-2 inline-flex h-7 items-center gap-2 rounded-lg px-2 text-left text-xs text-muted hover:bg-fg/[0.045] hover:text-fg pointer-coarse:h-11"
        >
          <IconImage size={13} className="shrink-0 text-faint group-hover/tool:text-muted" />
          <span>{open ? "Hide preview" : "Show preview"}</span>
          {file ? <span className="text-faint tabular-nums">{formatSize(file.size)}</span> : null}
          <IconChevron size={11} className={cx(CHEVRON, open && "rotate-90")} />
        </button>
        {open ? (
          <button
            type="button"
            onClick={() => onOpen(path)}
            aria-label={`Open ${path}`}
            className="mt-1 mb-0.5 block max-w-full cursor-zoom-in border-l border-ghost pl-3 text-left hover:border-fg"
          >
            <img src={shown.image} alt={title ?? path} className="max-h-40 max-w-full rounded-md border border-line" />
          </button>
        ) : null}
      </div>
    );
  }
  return (
    <button
      type="button"
      tabIndex={-1}
      aria-hidden
      onClick={() => onOpen(path)}
      className="mt-1 mb-0.5 block w-full border-l border-ghost pl-3 text-left hover:border-fg"
    >
      {title ? <span className="block truncate text-sm leading-6 text-fg">{title}</span> : null}
      {shown && "lines" in shown
        ? shown.lines.map((l, i) => (
            <span key={i} className="block truncate text-[13px] leading-5 text-faint">
              {l}
            </span>
          ))
        : null}
    </button>
  );
}
