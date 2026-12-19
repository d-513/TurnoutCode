// The Artifacts page's dialogs: naming, deleting, uploading, and sending a file to a chat.
import { useMemo, useState, type FormEvent, type ReactNode } from "react";
import type { Artifact, Block, ProjectId } from "../../bindings";
import { href } from "../../lib/router";
import { errorMessage } from "../../api/client";
import { relativeTime } from "../../lib/format";
import { notify, useApp } from "../../store/app";
import { Button, cx, Modal } from "../../components/ui";
import { Field, FileInput, SearchInput, TextField } from "../../components/form";
import { StatusMark } from "../../components/status";
import { baseName, cleanPath, formatSize, MAX_FILE_BYTES, nameProblem, UPLOADS_DIR } from "./files";
import { uploadFiles } from "./data";
import { BranchName } from "../../components/BranchName";

/** Asks once before something can't be undone. */
export function Confirm({
  title,
  children,
  action,
  danger,
  onConfirm,
  onClose,
}: {
  title: string;
  children: ReactNode;
  action: string;
  danger?: boolean;
  onConfirm: () => Promise<unknown> | void;
  onClose: () => void;
}) {
  const [busy, setBusy] = useState(false);
  return (
    <Modal
      title={title}
      size="sm"
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button
            variant={danger ? "danger" : "primary"}
            busy={busy}
            autoFocus
            onClick={async () => {
              setBusy(true);
              try {
                await onConfirm();
                onClose();
              } catch (e) {
                notify("error", errorMessage(e));
                setBusy(false);
              }
            }}
          >
            {action}
          </Button>
        </>
      }
    >
      <div className="text-sm text-pretty text-muted">{children}</div>
    </Modal>
  );
}

/**
 * A name for a new file or folder, or a new place for one: the whole path relative to the folder,
 * so typing `notes/x.md` also moves it.
 */
export function NameDialog({
  title,
  action,
  initial,
  taken,
  hint,
  onDone,
  onClose,
}: {
  title: string;
  action: string;
  initial: string;
  /** Paths that already exist. */
  taken: ReadonlySet<string>;
  hint?: ReactNode;
  onDone: (path: string) => Promise<unknown> | void;
  onClose: () => void;
}) {
  const [value, setValue] = useState(initial);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const path = cleanPath(value);
  const problem = nameProblem(value) ?? (path !== cleanPath(initial) && taken.has(path) ? `“${baseName(path)}” is already there` : null);
  const submit = async (e?: FormEvent) => {
    e?.preventDefault();
    if (problem || busy) return;
    if (path === cleanPath(initial)) return onClose();
    setBusy(true);
    try {
      await onDone(path);
      onClose();
    } catch (err) {
      setError(errorMessage(err));
      setBusy(false);
    }
  };
  // Select the name without its folder and extension, like file managers do.
  const select = (el: HTMLInputElement | null) => {
    if (!el || el.dataset.selected) return;
    el.dataset.selected = "1";
    const start = value.lastIndexOf("/") + 1;
    const dot = value.lastIndexOf(".");
    el.setSelectionRange(start, dot > start ? dot : value.length);
  };
  return (
    <Modal
      title={title}
      size="sm"
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" busy={busy} disabled={!!problem} onClick={() => void submit()}>
            {action}
          </Button>
        </>
      }
    >
      <form onSubmit={submit}>
        <Field label="Path in the folder" hint={hint} error={value.trim() && problem ? problem : error}>
          <TextField ref={select} mono autoFocus value={value} onValue={setValue} />
        </Field>
      </form>
    </Modal>
  );
}

/** Files from the computer, into `dir` (uploads/ unless a folder is open). */
export function UploadDialog({ projectId, dir, onDone, onClose }: { projectId: ProjectId; dir: string; onDone: (paths: string[]) => void; onClose: () => void }) {
  const [busy, setBusy] = useState(false);
  const target = dir || UPLOADS_DIR;
  return (
    <Modal title="Upload files" description={<>Into <span className="font-mono">{target}/</span></>} onClose={onClose}>
      <FileInput
        multiple
        busy={busy}
        maxBytes={MAX_FILE_BYTES}
        label="Choose files"
        hint={`Up to ${formatSize(MAX_FILE_BYTES)} each. Agents of every chat in this project can read them.`}
        onFiles={async (files) => {
          setBusy(true);
          const { paths, refused } = await upload(projectId, target, files);
          setBusy(false);
          if (paths.length) onDone(paths);
          if (!refused.length) onClose();
        }}
      />
    </Modal>
  );
}

/** Uploads and says what didn't work. */
export async function upload(projectId: ProjectId, dir: string, files: File[]) {
  const result = await uploadFiles(projectId, dir, files);
  for (const r of result.refused) notify("error", r);
  if (result.paths.length) notify("info", result.paths.length === 1 ? `Uploaded ${baseName(result.paths[0])}` : `Uploaded ${result.paths.length} files`);
  return result;
}

/** A chat of the project to send a file to: opens it with the file attached to the message being written. */
export function SendToChat({ projectId, path, onClose }: { projectId: ProjectId; path: string; onClose: () => void }) {
  const graph = useApp((s) => s.graphs[projectId]);
  const [query, setQuery] = useState("");
  const chats = useMemo(() => {
    const all: Block[] = [];
    for (const l of graph?.lanes ?? []) all.push(...l.blocks);
    const q = query.trim().toLowerCase();
    return all.filter((b) => !q || `${b.title} ${b.branch}`.toLowerCase().includes(q)).sort((a, b) => b.updated_at - a.updated_at);
  }, [graph, query]);
  return (
    <Modal title="Send to a chat" description={<>With <span className="font-mono">{baseName(path)}</span> attached to your next message.</>} onClose={onClose} size="lg">
      <SearchInput aria-label="Find a chat" placeholder="Find a chat" value={query} onValue={setQuery} autoFocus />
      {chats.length ? (
        <ul className="mt-3 divide-y divide-line-soft border-y border-line" aria-label="Chats">
          {chats.map((b) => (
            <li key={b.id}>
              <a
                href={`#/blocks/${encodeURIComponent(b.id)}?attach=${encodeURIComponent(path)}`}
                onClick={onClose}
                className="flex min-h-10 items-center gap-2.5 px-1 py-2 text-sm transition-colors hover:bg-fg/[0.04]"
              >
                <StatusMark status={b.status} />
                <span className="min-w-0 flex-1 truncate font-medium text-fg">{b.title || "Untitled chat"}</span>
                <BranchName name={b.branch} size={13} iconClassName="text-ghost" className="max-w-48! text-xs text-faint max-sm:hidden!" />
                <span className="w-16 shrink-0 text-right text-xs text-faint tabular-nums">{relativeTime(b.updated_at)}</span>
              </a>
            </li>
          ))}
        </ul>
      ) : (
        <p className={cx("mt-3 text-sm text-muted")}>{graph ? (query ? "No chat has that in its name." : "This project has no chats yet.") : "Loading chats…"}</p>
      )}
    </Modal>
  );
}

/** A new Build chat with the plan in its first message, on the branch the plan was written on (else the default). */
export const buildHref = (projectId: ProjectId, plan: Pick<Artifact, "path" | "branch">) =>
  href({ name: "new-chat", projectId, branch: plan.branch ?? undefined, attach: [plan.path], step: "build" });
