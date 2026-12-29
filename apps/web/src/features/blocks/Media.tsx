// What agents show in a chat (`SessionPayload` `media`): images, audio and video inline, everything else as one line
// that opens it (the artifact beside the chat, the file on the Code page, a page in the browser). Bytes come from the
// Hub with the login (`GET /blocks/{id}/media/{hash}`), never from anywhere else. Also images in agents' Markdown
// that point at the project's artifacts.
import { createContext, useContext, useEffect, useMemo, useState, type ReactNode } from "react";
import type { BlockId, ProjectId } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { href } from "../../lib/router";
import { useApp } from "../../store/app";
import { Button, Modal, Skeleton, cx } from "../../components/ui";
import { IconChevron, IconImage } from "../../components/icons";
import { useArtifacts, useViewUrl } from "../artifacts/data";
import { formatSize } from "../artifacts/files";
import { openArtifact } from "./Attachments";
import { artifactPath, looks, type Shown } from "./shownFiles";

// --- bytes -------------------------------------------------------------------------------------

/** Object URLs by chat and hash: the same bytes are fetched once. */
const loaded = new Map<string, Promise<string>>();

function load(blockId: BlockId, hash: string): Promise<string> {
  const key = `${blockId}/${hash}`;
  let p = loaded.get(key);
  if (!p) {
    p = api.blockMedia(blockId, hash).then((b) => URL.createObjectURL(b));
    // A failure may be temporary (the node hasn't sent it yet): ask again next time.
    p.catch(() => loaded.delete(key));
    loaded.set(key, p);
  }
  return p;
}

function useBytes(blockId: BlockId, hash: string | null | undefined): { url?: string; error?: string } {
  const [got, setGot] = useState<{ hash: string; url?: string; error?: string } | null>(null);
  useEffect(() => {
    if (!hash) return;
    let live = true;
    load(blockId, hash).then(
      (url) => live && setGot({ hash, url }),
      (e) => live && setGot({ hash, error: errorMessage(e) }),
    );
    return () => {
      live = false;
    };
  }, [blockId, hash]);
  return got && got.hash === hash ? got : {};
}

async function download(blockId: BlockId, hash: string, name: string) {
  const a = document.createElement("a");
  a.href = await load(blockId, hash);
  a.download = name;
  a.click();
}

// --- in the chat -------------------------------------------------------------------------------

/** Files the agent showed one after the other. */
export function MediaFiles({ projectId, blockId, files }: { projectId: ProjectId; blockId: BlockId; files: Shown[] }) {
  return (
    <div className="flex min-w-0 flex-col gap-2">
      {files.map((f, i) => (
        <ShownFile key={`${f.hash ?? ""}${i}`} projectId={projectId} blockId={blockId} file={f} />
      ))}
    </div>
  );
}

function ShownFile({ projectId, blockId, file: f }: { projectId: ProjectId; blockId: BlockId; file: Shown }) {
  const kind = looks(f);
  const [expanded, setExpanded] = useState(false);
  const [big, setBig] = useState(false);
  const [dims, setDims] = useState<{ w: number; h: number } | null>(null);
  const { list } = useArtifacts(projectId);
  const branch = useApp((s) => s.details[blockId]?.block.branch);
  const artifact = f.source.kind === "artifact" ? f.source.path : null;
  const artifactEntry = artifact ? list?.files.find((x) => x.path === artifact) : undefined;
  const isImage = kind === "image" || (!!artifact && !f.hash && artifactEntry?.kind === "image");

  if (isImage) {
    const label = f.source.kind === "artifact" || f.source.kind === "file" ? f.source.path : f.name;
    const sizeText = f.bytes != null ? formatSize(f.bytes) : artifactEntry ? formatSize(artifactEntry.size) : null;
    const dimsText = dims ? `${dims.w}×${dims.h}` : null;
    const meta = [dimsText, sizeText].filter(Boolean).join(", ");
    const title = [label, f.caption, meta].filter(Boolean).join(", ");
    return (
      <div className="min-w-0">
        <div className="flex min-w-0 items-center gap-2">
          <button
            type="button"
            aria-expanded={expanded}
            title={title}
            onClick={() => setExpanded((e) => !e)}
            className="group/tool -mx-2 inline-flex h-7 max-w-[calc(100%+1rem)] min-w-0 items-center gap-2 rounded-lg px-2 text-left text-[13px] text-muted hover:bg-fg/[0.045] hover:text-fg pointer-coarse:h-11"
          >
            <IconImage size={13} className="shrink-0 text-faint group-hover/tool:text-muted" />
            <span className="min-w-0 truncate font-mono text-[13px] text-fg">{label}</span>
            {f.caption ? <span className="min-w-0 truncate text-[13px] text-muted">{f.caption}</span> : null}
            {meta ? <span className="shrink-0 text-xs text-faint tabular-nums">{meta}</span> : null}
            <span className="shrink-0 text-xs text-faint group-hover/tool:text-muted">{expanded ? "Hide" : "Show"}</span>
            <IconChevron size={11} className={cx("shrink-0 text-ghost transition-transform duration-150 group-hover/tool:text-muted", expanded && "rotate-90")} />
          </button>
          {artifact ? (
            <button
              type="button"
              onClick={() => openArtifact(blockId, artifact)}
              className="shrink-0 text-xs text-faint underline-offset-2 hover:text-fg hover:underline pointer-coarse:min-h-11"
            >
              Open
            </button>
          ) : f.source.kind === "file" ? (
            <a
              href={href({ name: "code", projectId, ...(branch ? { branch } : {}), path: f.source.path })}
              className="shrink-0 text-xs text-faint underline-offset-2 hover:text-fg hover:underline pointer-coarse:min-h-11"
            >
              Open
            </a>
          ) : null}
        </div>
        {expanded ? (
          kind === "image" ? (
            <Thumb blockId={blockId} file={f} onOpen={() => setBig(true)} onDimensions={setDims} />
          ) : artifact ? (
            <ArtifactThumb projectId={projectId} path={artifact} onOpen={() => openArtifact(blockId, artifact)} onDimensions={setDims} />
          ) : null
        ) : null}
        {big ? <Enlarged blockId={blockId} file={f} onClose={() => setBig(false)} /> : null}
      </div>
    );
  }

  return (
    <div className="min-w-0">
      <div className="flex min-w-0 items-baseline gap-2">
        <Opener projectId={projectId} blockId={blockId} file={f} />
        {f.caption ? <span className="min-w-0 truncate text-[13px] text-muted">{f.caption}</span> : null}
      </div>
      {kind === "audio" || kind === "video" ? <Player blockId={blockId} file={f} kind={kind} /> : null}
    </div>
  );
}

const NAME = "min-w-0 truncate text-left font-mono text-[13px] text-fg underline-offset-2 hover:underline pointer-coarse:min-h-11";

/** The file's name, which leads to where it is: the artifact, the branch's file, the page, or the bytes. */
function Opener({ projectId, blockId, file: f, onEnlarge }: { projectId: ProjectId; blockId: BlockId; file: Shown; onEnlarge?: () => void }) {
  const branch = useApp((s) => s.details[blockId]?.block.branch);
  const s = f.source;
  const size = f.bytes != null ? formatSize(f.bytes) : null;
  const title = [s.kind === "artifact" || s.kind === "file" ? s.path : s.kind === "link" ? s.uri : f.name, size].filter(Boolean).join(", ");
  if (s.kind === "artifact")
    return (
      <button type="button" title={title} onClick={() => openArtifact(blockId, s.path)} className={NAME}>
        {s.path}
      </button>
    );
  if (s.kind === "file")
    return (
      <a title={title} href={href({ name: "code", projectId, ...(branch ? { branch } : {}), path: s.path })} className={NAME}>
        {s.path}
      </a>
    );
  if (s.kind === "link" && /^https?:/i.test(s.uri))
    return (
      <a title={title} href={s.uri} target="_blank" rel="noreferrer" className={NAME}>
        {f.name}
      </a>
    );
  if (onEnlarge)
    return (
      <button type="button" title={title} onClick={onEnlarge} className={NAME}>
        {f.name}
      </button>
    );
  const hash = f.hash;
  if (hash)
    return (
      <button type="button" title={`Download ${title}`} onClick={() => void download(blockId, hash, f.name)} className={NAME}>
        {f.name}
      </button>
    );
  return (
    <span title={title} className="min-w-0 truncate font-mono text-[13px] text-muted">
      {f.name}
    </span>
  );
}

const THUMB = "mt-1.5 block max-h-60 max-w-full rounded-md border border-line bg-surface object-contain";

function Missing({ error }: { error: string }) {
  return <p className="mt-1 text-xs text-faint">{/404|isn't on the Hub/.test(error) ? "The node hasn't sent this file to the Hub." : error}</p>;
}

function Thumb({
  blockId,
  file: f,
  onOpen,
  onDimensions,
}: {
  blockId: BlockId;
  file: Shown;
  onOpen: () => void;
  onDimensions?: (d: { w: number; h: number }) => void;
}) {
  const { url, error } = useBytes(blockId, f.hash);
  const [broken, setBroken] = useState(false);
  if (error) return <Missing error={error} />;
  if (broken) return <Missing error="This file can't be shown as a picture." />;
  if (!url) return <Skeleton className="mt-1.5 h-24 w-40 rounded-md" />;
  return (
    <button type="button" onClick={onOpen} aria-label={`Enlarge ${f.name}`} className="block max-w-full cursor-zoom-in">
      <img
        src={url}
        alt={f.caption ?? f.name}
        onLoad={(e) => {
          const { naturalWidth: w, naturalHeight: h } = e.currentTarget;
          if (w && h) onDimensions?.({ w, h });
        }}
        onError={() => setBroken(true)}
        className={THUMB}
      />
    </button>
  );
}

function Player({ blockId, file: f, kind }: { blockId: BlockId; file: Shown; kind: "audio" | "video" }) {
  const { url, error } = useBytes(blockId, f.hash);
  if (error) return <Missing error={error} />;
  if (!url) return <Skeleton className={cx("mt-1.5 rounded-md", kind === "video" ? "h-40 w-64" : "h-10 w-72")} />;
  return kind === "video" ? (
    <video src={url} controls preload="metadata" className="mt-1.5 block max-h-80 max-w-full rounded-md border border-line bg-surface" />
  ) : (
    <audio src={url} controls preload="metadata" className="mt-1.5 block w-full max-w-md" />
  );
}

/** An image of the artifacts that the agent pointed at, as it is now. */
function ArtifactThumb({
  projectId,
  path,
  onOpen,
  onDimensions,
}: {
  projectId: ProjectId;
  path: string;
  onOpen: () => void;
  onDimensions?: (d: { w: number; h: number }) => void;
}) {
  const { list } = useArtifacts(projectId);
  const view = useViewUrl(projectId);
  const a = list?.files.find((f) => f.path === path);
  if (!a || a.kind !== "image" || !view) return null;
  return (
    <button type="button" onClick={onOpen} aria-label={`Open ${path}`} className="block max-w-full cursor-zoom-in">
      <img
        src={view(a.path, a.hash)}
        alt={a.title ?? path}
        loading="lazy"
        onLoad={(e) => {
          const { naturalWidth: w, naturalHeight: h } = e.currentTarget;
          if (w && h) onDimensions?.({ w, h });
        }}
        className={THUMB}
      />
    </button>
  );
}

function Enlarged({ blockId, file: f, onClose }: { blockId: BlockId; file: Shown; onClose: () => void }) {
  const { url, error } = useBytes(blockId, f.hash);
  const [actual, setActual] = useState(false);
  const [size, setSize] = useState<{ w: number; h: number } | null>(null);
  const hash = f.hash;
  return (
    <Modal
      title={f.name}
      description={[f.caption, size ? `${size.w} × ${size.h}` : null].filter(Boolean).join(", ") || undefined}
      size="xl"
      onClose={onClose}
      footer={
        hash ? (
          <Button variant="secondary" onClick={() => void download(blockId, hash, f.name)}>
            Download
          </Button>
        ) : undefined
      }
    >
      {error ? (
        <Missing error={error} />
      ) : !url ? (
        <Skeleton className="h-64 w-full rounded-md" />
      ) : (
        <button
          type="button"
          onClick={() => setActual((a) => !a)}
          aria-label={actual ? "Fit to the window" : "Actual size"}
          className={cx("flex max-h-[70dvh] w-full overflow-auto bg-surface", actual ? "cursor-zoom-out items-start justify-start" : "cursor-zoom-in items-center justify-center")}
        >
          <img
            src={url}
            alt={f.caption ?? f.name}
            onLoad={(e) => setSize({ w: e.currentTarget.naturalWidth, h: e.currentTarget.naturalHeight })}
            className={cx("block", actual ? "max-w-none" : "max-h-[70dvh] max-w-full object-contain")}
          />
        </button>
      )}
    </Modal>
  );
}

// --- Markdown ----------------------------------------------------------------------------------

/** The chat that Markdown is drawn in, for images that point at its project's artifacts. */
const ChatScope = createContext<{ projectId: ProjectId; blockId: BlockId } | null>(null);

export function MediaScope({ projectId, blockId, children }: { projectId: ProjectId; blockId: BlockId; children: ReactNode }) {
  const scope = useMemo(() => ({ projectId, blockId }), [projectId, blockId]);
  return <ChatScope.Provider value={scope}>{children}</ChatScope.Provider>;
}

/**
 * `img` in an agent's Markdown. An image of the project's artifacts is shown (through the sandboxed view URL);
 * anything else stays a link, as nothing is loaded from elsewhere.
 */
export function ChatImage({ src, alt }: { src?: string; alt?: string }) {
  const scope = useContext(ChatScope);
  if (!scope || !src) return <Elsewhere src={src}>{alt || "Image"}</Elsewhere>;
  return <ArtifactImage {...scope} src={src} alt={alt} />;
}

function ArtifactImage({ projectId, blockId, src, alt }: { projectId: ProjectId; blockId: BlockId; src: string; alt?: string }) {
  const { list } = useArtifacts(projectId);
  const view = useViewUrl(projectId);
  const [expanded, setExpanded] = useState(false);
  const [dims, setDims] = useState<{ w: number; h: number } | null>(null);
  const path = artifactPath(src, list);
  const a = path ? list?.files.find((f) => f.path === path) : undefined;
  if (!path || !a) return <Elsewhere src={src}>{alt || "Image"}</Elsewhere>;
  if (a.kind !== "image" || !view)
    return (
      <button type="button" onClick={() => openArtifact(blockId, path)} className="underline underline-offset-2">
        {alt || path}
      </button>
    );
  const meta = [dims ? `${dims.w}×${dims.h}` : null, formatSize(a.size)].filter(Boolean).join(", ");
  return (
    <span className="my-1 inline-flex max-w-full flex-col align-top">
      <button
        type="button"
        aria-expanded={expanded}
        onClick={() => setExpanded((e) => !e)}
        className="group/tool inline-flex h-7 max-w-full items-center gap-2 rounded-lg border border-line bg-surface px-2.5 text-left text-[13px] text-muted hover:border-line-strong hover:text-fg pointer-coarse:h-11"
      >
        <IconImage size={13} className="shrink-0 text-faint group-hover/tool:text-muted" />
        <span className="min-w-0 truncate text-fg">{alt || path}</span>
        {alt && alt !== path ? <span className="min-w-0 truncate font-mono text-xs text-faint">{path}</span> : null}
        {meta ? <span className="shrink-0 text-xs text-faint tabular-nums">{meta}</span> : null}
        <span className="shrink-0 text-xs text-faint group-hover/tool:text-muted">{expanded ? "Hide" : "Show"}</span>
        <IconChevron size={11} className={cx("shrink-0 text-ghost transition-transform duration-150 group-hover/tool:text-muted", expanded && "rotate-90")} />
      </button>
      {expanded ? (
        <button type="button" onClick={() => openArtifact(blockId, path)} aria-label={`Open ${path}`} className="mt-1.5 block max-w-full cursor-zoom-in">
          <img
            src={view(a.path, a.hash)}
            alt={alt ?? path}
            loading="lazy"
            onLoad={(e) => {
              const { naturalWidth: w, naturalHeight: h } = e.currentTarget;
              if (w && h) setDims({ w, h });
            }}
            className="block max-h-80 max-w-full rounded-md border border-line bg-surface object-contain"
          />
        </button>
      ) : null}
    </span>
  );
}

function Elsewhere({ src, children }: { src?: string; children: ReactNode }) {
  if (!src || !/^https?:/i.test(src)) return <span title={src}>{children}</span>;
  return (
    <a href={src} target="_blank" rel="noreferrer">
      {children}
    </a>
  );
}
