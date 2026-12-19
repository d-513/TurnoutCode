// Files that go with a message: the Attach menu (this computer, or the artifacts), files dropped on or pasted into a
// message bar, their upload into `uploads/`, and the chips under the text. Shared by every place a message is written.
import { useState, type ClipboardEvent, type DragEvent, type ReactNode } from "react";
import type { ArtifactKind, BlockId, ProjectId } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { navigate } from "../../lib/router";
import { cx, IconButton, Menu, Spinner } from "../../components/ui";
import { useFileDialog } from "../../components/form";
import { IconArrowUp, IconFolder, IconPaperclip, IconX } from "../../components/icons";
import { ArtifactPicker } from "../artifacts/ArtifactPicker";
import { findArtifact, remember, useArtifacts } from "./artifactFiles";
import { fileName, KIND_LABEL, kindOf, MAX_FILE_BYTES, megabytes, pastedName, uploadPath } from "./attach";
import { attach, changeDraft, useDraft, type DraftKey, type Upload } from "./drafts";

/** The file beside the chat. */
export const openArtifact = (blockId: BlockId, path: string) => navigate({ name: "block", blockId, tab: "session", artifact: path });

let uploads = 0;
/** Paths being uploaded right now, per project: two uploads must not pick the same name. */
const claimed = new Map<ProjectId, Set<string>>();

/** Uploads into `uploads/` under names nobody has, then attaches them. One that fails stays as a chip that says why. */
export async function attachFiles(projectId: ProjectId, key: DraftKey, files: File[]) {
  const added: Upload[] = files.map((file) => ({ id: ++uploads, file, ...(file.size > MAX_FILE_BYTES ? { error: `Over ${megabytes(MAX_FILE_BYTES)}` } : {}) }));
  changeDraft(key, (d) => ({ uploads: [...d.uploads, ...added] }));
  await send(projectId, key, added.filter((u) => !u.error));
}

export function retryUpload(projectId: ProjectId, key: DraftKey, u: Upload) {
  changeDraft(key, (d) => ({ uploads: d.uploads.map((x) => (x.id === u.id ? { id: u.id, file: u.file } : x)) }));
  void send(projectId, key, [u]);
}

async function send(projectId: ProjectId, key: DraftKey, list: Upload[]) {
  if (!list.length) return;
  const failed = (u: Upload, error: string) => changeDraft(key, (d) => ({ uploads: d.uploads.map((x) => (x.id === u.id ? { ...x, error } : x)) }));
  let taken: Set<string>;
  try {
    taken = new Set((await api.listArtifacts(projectId)).files.map((f) => f.path.toLowerCase()));
  } catch (e) {
    list.forEach((u) => failed(u, errorMessage(e)));
    return;
  }
  const mine = claimed.get(projectId) ?? new Set<string>();
  claimed.set(projectId, mine);
  mine.forEach((p) => taken.add(p));
  await Promise.all(
    list.map(async (u) => {
      const path = uploadPath(u.file.name, taken);
      mine.add(path.toLowerCase());
      try {
        const done = await api.putArtifact(projectId, path, u.file);
        remember(projectId, done);
        changeDraft(key, (d) =>
          // Removed while it was on its way: it stays in the artifacts, but not in the message.
          d.uploads.some((x) => x.id === u.id) ? { uploads: d.uploads.filter((x) => x.id !== u.id), attachments: [...new Set([...d.attachments, done.path])] } : {},
        );
      } catch (e) {
        failed(u, errorMessage(e));
      } finally {
        mine.delete(path.toLowerCase());
      }
    }),
  );
}

/** The menu, the dialogs, and what a message bar needs so that files can be dropped on it or pasted into it. */
export function useAttach(projectId: ProjectId, key: DraftKey, disabled = false) {
  const [picking, setPicking] = useState(false);
  const [over, setOver] = useState(false);
  const add = (files: File[]) => void attachFiles(projectId, key, files);
  const disk = useFileDialog({ onFiles: add, label: "Attach from this computer", multiple: true });
  const carriesFiles = (e: DragEvent) => !disabled && e.dataTransfer.types.includes("Files");
  return {
    menu: (
      <Menu
        label="Attach"
        align="start"
        trigger={
          <span className="flex size-7 items-center justify-center pointer-coarse:size-11">
            <IconPaperclip size={14} />
          </span>
        }
        items={[
          { label: "From this computer…", icon: <IconArrowUp size={14} />, onSelect: disk.open, disabled },
          { label: "From artifacts…", icon: <IconFolder size={14} />, onSelect: () => setPicking(true), disabled },
        ]}
      />
    ),
    dialogs: (
      <>
        {disk.input}
        <ArtifactPicker projectId={projectId} open={picking} onClose={() => setPicking(false)} onPick={(paths) => attach(key, paths)} />
      </>
    ),
    /** Draw `<DropHint />` inside the element these go on, which must be `relative`. */
    over,
    drop: {
      onDragOver: (e: DragEvent) => {
        if (!carriesFiles(e)) return;
        e.preventDefault();
        setOver(true);
      },
      onDragLeave: (e: DragEvent) => {
        if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setOver(false);
      },
      onDrop: (e: DragEvent) => {
        setOver(false);
        if (!carriesFiles(e)) return;
        e.preventDefault();
        add([...e.dataTransfer.files]);
      },
    },
    onPaste: (e: ClipboardEvent) => {
      const files = [...e.clipboardData.files];
      if (!files.length || disabled) return;
      e.preventDefault();
      const now = new Date();
      add(files.map((f) => new File([f], pastedName(f, now), { type: f.type })));
    },
  };
}

export function DropHint() {
  return (
    <div className="pointer-events-none absolute inset-0 z-10 flex items-center justify-center rounded-[inherit] bg-field/90 text-sm text-fg outline outline-fg -outline-offset-1">
      Drop to attach
    </div>
  );
}

/** Ready to send, or on the way there. Under the text of a message being written. */
export function DraftAttachments({ projectId, draftKey, onOpen, className }: { projectId: ProjectId; draftKey: DraftKey; onOpen?: (path: string) => void; className?: string }) {
  const { attachments, uploads } = useDraft(draftKey);
  if (!attachments.length && !uploads.length) return null;
  return (
    <Chips projectId={projectId} paths={attachments} onOpen={onOpen} className={className} remove={(p) => changeDraft(draftKey, (d) => ({ attachments: d.attachments.filter((x) => x !== p) }))}>
      {uploads.map((u) => (
        <li key={u.id}>
          <Uploading
            upload={u}
            onRetry={u.file.size > MAX_FILE_BYTES ? undefined : () => retryUpload(projectId, draftKey, u)}
            onRemove={() => changeDraft(draftKey, (d) => ({ uploads: d.uploads.filter((x) => x.id !== u.id) }))}
          />
        </li>
      ))}
    </Chips>
  );
}

/** What went with a message. */
export function Chips({
  projectId,
  paths,
  onOpen,
  remove,
  className,
  children,
}: {
  projectId: ProjectId;
  paths: string[];
  onOpen?: (path: string) => void;
  remove?: (path: string) => void;
  className?: string;
  children?: ReactNode;
}) {
  const { list } = useArtifacts(projectId);
  return (
    <ul aria-label="Attachments" className={cx("flex flex-wrap gap-1.5", className)}>
      {paths.map((p) => {
        const known = findArtifact(list, p);
        return (
          <li key={p} className="min-w-0 max-w-full">
            <Chip path={p} kind={known?.kind ?? kindOf(p)} gone={!!list && !known} onOpen={onOpen} onRemove={remove && (() => remove(p))} />
          </li>
        );
      })}
      {children}
    </ul>
  );
}

const CHIP = "inline-flex h-7 max-w-full min-w-0 items-center rounded-md text-xs outline outline-line-strong -outline-offset-1 pointer-coarse:h-11";

function Chip({ path, kind, gone, onOpen, onRemove }: { path: string; kind: ArtifactKind; gone: boolean; onOpen?: (path: string) => void; onRemove?: () => void }) {
  const name = fileName(path);
  const label = (
    <>
      <span className={cx("min-w-0 truncate font-mono", gone ? "text-faint line-through" : "text-fg")}>{name}</span>
      <span className="shrink-0 text-faint">{gone ? "Deleted" : KIND_LABEL[kind]}</span>
    </>
  );
  return (
    <span className={CHIP} title={path}>
      {onOpen && !gone ? (
        <button
          type="button"
          onClick={() => onOpen(path)}
          aria-label={`Open ${path}`}
          className={cx("flex h-full min-w-0 items-center gap-1.5 rounded-md pl-2 transition-colors hover:bg-fg/[0.05]", onRemove ? "pr-1" : "pr-2")}
        >
          {label}
        </button>
      ) : (
        <span className={cx("flex min-w-0 items-center gap-1.5 pl-2", onRemove ? "pr-1" : "pr-2")}>{label}</span>
      )}
      {onRemove ? <Remove name={name} onClick={onRemove} /> : null}
    </span>
  );
}

function Uploading({ upload: u, onRetry, onRemove }: { upload: Upload; onRetry?: () => void; onRemove: () => void }) {
  return (
    <span className={CHIP} title={u.error ? `${u.file.name}: ${u.error}` : `Uploading ${u.file.name}`}>
      <span className="flex min-w-0 items-center gap-1.5 pr-1 pl-2">
        {u.error ? null : <Spinner size={10} className="text-muted" />}
        <span className={cx("min-w-0 truncate font-mono", u.error ? "text-err" : "text-muted")}>{u.file.name}</span>
        <span role={u.error ? "alert" : undefined} className={cx("shrink-0", u.error ? "text-err" : "text-faint")}>
          {u.error ? (u.file.size > MAX_FILE_BYTES ? u.error : "Failed") : "Uploading"}
        </span>
      </span>
      {u.error && onRetry ? (
        <button type="button" onClick={onRetry} className="h-full px-1.5 text-fg underline-offset-2 hover:underline">
          Retry
        </button>
      ) : null}
      <Remove name={u.file.name} onClick={onRemove} />
    </span>
  );
}

function Remove({ name, onClick }: { name: string; onClick: () => void }) {
  return (
    <IconButton label={`Remove ${name}`} tooltip={false} size="xs" className="mr-0.5 text-faint" onClick={onClick}>
      <IconX size={11} />
    </IconButton>
  );
}
