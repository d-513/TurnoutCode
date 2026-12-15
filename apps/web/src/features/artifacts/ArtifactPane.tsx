// One file of the project's artifacts beside a chat: the same viewers as the Artifacts page, smaller.
// Selected text can be quoted into the message being written.
import { createContext, useContext, useMemo, useRef, type ReactNode } from "react";
import type { ProjectId } from "../../bindings";
import { href, navigate } from "../../lib/router";
import { ButtonLink, IconButton } from "../../components/ui";
import { IconX } from "../../components/icons";
import { SelectionQuote } from "../blocks/SelectionQuote";
import { useArtifact, useArtifacts } from "./data";
import { Loading } from "./Documents";
import { Byline, EnvProvider, titleOf, useEnv, type Env, type FrameProps } from "./Frame";
import { ArtifactBody } from "./Viewer";

export function ArtifactPane({ projectId, path, onClose, onQuote }: { projectId: ProjectId; path: string; onClose(): void; onQuote?(text: string): void }) {
  const entry = useArtifacts(projectId);
  const artifact = useArtifact(projectId, path);
  const body = useRef<HTMLDivElement>(null);
  const env = useMemo<Env | null>(
    () => (artifact ? { projectId, artifact, compact: true, Frame: PaneFrame, open: (p) => navigate({ name: "artifacts", projectId, path: p }) } : null),
    [projectId, artifact],
  );
  const header = (title: string) => (
    <header className="flex shrink-0 items-center gap-2 border-b border-line py-2 pr-2 pl-4">
      <div className="min-w-0 flex-1">
        <h2 className="truncate text-sm font-semibold text-fg">{title}</h2>
        <p className="truncate font-mono text-xs text-faint">{path}</p>
      </div>
      <ButtonLink size="sm" variant="ghost" href={href({ name: "artifacts", projectId, path })}>
        Open in Artifacts
      </ButtonLink>
      <IconButton label="Close" onClick={onClose}>
        <IconX size={14} />
      </IconButton>
    </header>
  );
  return (
    <div ref={body} className="flex h-full min-h-0 flex-col bg-bg" aria-label={`File ${path}`} role="region">
      {artifact && env ? (
        <PaneHeader.Provider value={header(titleOf(artifact))}>
          <EnvProvider value={env}>
            <ArtifactBody key={artifact.path} />
          </EnvProvider>
        </PaneHeader.Provider>
      ) : (
        <>
          {header(path.slice(path.lastIndexOf("/") + 1))}
          {entry.list || entry.error ? <p className="p-4 text-sm text-muted">{entry.error ? `Couldn't load the artifacts: ${entry.error}` : "This file is gone: it was deleted, moved or renamed."}</p> : <Loading />}
        </>
      )}
      {onQuote ? <SelectionQuote within={body} onQuote={onQuote} /> : null}
    </div>
  );
}

/** The pane's own header: the frame puts it on top of what the viewer adds. */
const PaneHeader = createContext<ReactNode>(null);

function PaneFrame({ actions, note, children }: FrameProps) {
  const { projectId, artifact } = useEnv();
  const header = useContext(PaneHeader);
  return (
    <>
      {header}
      <div className="flex shrink-0 flex-wrap items-center gap-x-3 gap-y-1.5 border-b border-line px-4 py-2 empty:hidden">
        <Byline projectId={projectId} artifact={artifact} className="min-w-0 flex-1 basis-40" />
        {actions ? <div className="flex shrink-0 flex-wrap items-center gap-2">{actions}</div> : null}
      </div>
      {note}
      <div className="flex min-h-0 flex-1 flex-col">{children}</div>
    </>
  );
}
