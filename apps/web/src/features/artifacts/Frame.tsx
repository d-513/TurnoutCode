// What every viewer stands in: on the Artifacts page a header with the file's name, who wrote it and its
// actions; beside a chat (`ArtifactPane`) the same, smaller. Viewers say what they add through `useFrame`.
import { createContext, useContext, type ReactNode } from "react";
import type { Artifact, ProjectId } from "../../bindings";
import { href } from "../../lib/router";
import { relativeTime } from "../../lib/format";
import { useApp } from "../../store/app";
import { cx } from "../../components/ui";
import { baseName, formatSize, KIND_LABEL } from "./files";
import { BranchName } from "../../components/BranchName";

export type FrameProps = {
  /** Buttons for this kind: Edit, Build this, Open in new tab, … The first primary one is the main action. */
  actions?: ReactNode;
  /** A line under the header: a plan's progress, a conflict. */
  note?: ReactNode;
  children: ReactNode;
};

export type Env = {
  projectId: ProjectId;
  artifact: Artifact;
  /** Beside a chat: less room, fewer words. */
  compact: boolean;
  Frame: (p: FrameProps) => ReactNode;
  /** Select another file (a link in a document, a whiteboard saved under a new name). */
  open: (path: string) => void;
};

const EnvContext = createContext<Env | null>(null);
export const EnvProvider = EnvContext.Provider;
export function useEnv(): Env {
  const env = useContext(EnvContext);
  if (!env) throw new Error("viewer outside a frame");
  return env;
}

/** The chat that changed a file last, if the app knows it. */
export function useAuthor(projectId: ProjectId, a: Artifact): { chat: { id: string; title: string } | null; branch: string | null; node: string | null } {
  const title = useApp((s) => {
    if (!a.block_id) return null;
    const d = s.details[a.block_id]?.block;
    if (d) return d.title;
    for (const l of s.graphs[projectId]?.lanes ?? []) for (const b of l.blocks) if (b.id === a.block_id) return b.title;
    return null;
  });
  const node = useApp((s) => (a.node_id ? (s.nodes?.find((n) => n.id === a.node_id)?.name ?? null) : null));
  return { chat: a.block_id ? { id: a.block_id, title: title || "a chat" } : null, branch: a.branch ?? null, node };
}

/** "Written by Fix login on feat/login, 3m ago, 12 kB". */
export function Byline({ projectId, artifact: a, size = true, className }: { projectId: ProjectId; artifact: Artifact; size?: boolean; className?: string }) {
  const { chat, branch } = useAuthor(projectId, a);
  return (
    <p className={cx("min-w-0 text-xs text-muted", className)}>
      {chat ? (
        <>
          {a.created_at === a.updated_at ? "Written" : "Changed"} by{" "}
          <a href={href({ name: "block", blockId: chat.id, tab: "session" })} className="font-medium text-fg underline-offset-4 hover:underline">
            {chat.title}
          </a>
          {branch ? (
            <>
              {" "}
              on <BranchName inline name={branch} size={11} className="text-[0.75rem]" />
            </>
          ) : null}
        </>
      ) : (
        <>{a.created_at === a.updated_at ? "Added" : "Changed"} by you</>
      )}
      <span className="tabular-nums">
        , <time dateTime={new Date(a.updated_at).toISOString()} title={new Date(a.updated_at).toLocaleString()}>{relativeTime(a.updated_at)}</time>
        {size ? `, ${formatSize(a.size)}` : ""}
      </span>
    </p>
  );
}

export const titleOf = (a: Artifact) => a.title?.trim() || baseName(a.path);
export const kindWord = (a: Artifact) => KIND_LABEL[a.kind];
