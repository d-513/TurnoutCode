// Picks the viewer for a file's kind. Files whose content runs or plays (HTML, PDF, media) come from the
// view URL: another origin without the app's login, and HTML only in a sandboxed frame.
import { useState } from "react";
import { notify } from "../../store/app";
import { errorMessage } from "../../api/client";
import { Button, ButtonLink, cx, Segmented } from "../../components/ui";
import { downloadArtifact, useViewUrl } from "./data";
import { Loading, TextKindView } from "./Documents";
import { formatSize, KIND_LABEL } from "./files";
import { useEnv } from "./Frame";
import { KindGlyph } from "./glyphs";

export function ArtifactBody() {
  const { artifact } = useEnv();
  switch (artifact.kind) {
    case "html":
      return <HtmlView />;
    case "image":
      return <ImageView />;
    case "pdf":
      return <PdfView />;
    case "video":
    case "audio":
      return <MediaView />;
    case "other":
      return <OtherView />;
    default:
      return <TextKindView kind={artifact.kind} />;
  }
}

/** HTML gets these and nothing else: never `allow-same-origin`, so it can't reach the app or its login. */
export const HTML_SANDBOX = "allow-scripts allow-popups allow-forms allow-modals allow-downloads";

function NewTab({ url, label = "Open in new tab" }: { url: string | null; label?: string }) {
  return (
    <ButtonLink size="sm" href={url ?? undefined} target="_blank" rel="noopener noreferrer" aria-disabled={!url}>
      {label}
    </ButtonLink>
  );
}

type Width = "desktop" | "phone";

function HtmlView() {
  const { projectId, artifact, compact, Frame } = useEnv();
  const view = useViewUrl(projectId);
  const [reloads, setReloads] = useState(0);
  const [width, setWidth] = useState<Width>("desktop");
  const url = view?.(artifact.path, artifact.hash) ?? null;
  return (
    <Frame
      actions={
        <>
          {compact ? null : (
            <Segmented<Width>
              label="Width"
              value={width}
              onChange={setWidth}
              options={[
                { value: "desktop", label: "Desktop" },
                { value: "phone", label: "Phone" },
              ]}
              className="max-md:hidden"
            />
          )}
          <Button size="sm" variant="ghost" onClick={() => setReloads((n) => n + 1)}>
            Reload
          </Button>
          <NewTab url={url} />
        </>
      }
    >
      <div className={cx("flex min-h-0 flex-1 justify-center", width === "phone" && "bg-surface py-4")}>
        {url ? (
          <iframe
            key={reloads}
            title={artifact.title || artifact.path}
            src={url}
            sandbox={HTML_SANDBOX}
            referrerPolicy="no-referrer"
            className={cx("h-full min-h-0 bg-white", width === "phone" ? "w-[390px] max-w-full rounded-lg shadow-pop" : "w-full")}
          />
        ) : (
          <Loading />
        )}
      </div>
    </Frame>
  );
}

function ImageView() {
  const { projectId, artifact, Frame } = useEnv();
  const view = useViewUrl(projectId);
  const [actual, setActual] = useState(false);
  const [size, setSize] = useState<{ w: number; h: number } | null>(null);
  const url = view?.(artifact.path, artifact.hash) ?? null;
  return (
    <Frame
      actions={
        <>
          {size ? <span className="text-xs text-faint tabular-nums">{size.w} × {size.h}</span> : null}
          <NewTab url={url} />
        </>
      }
    >
      <div className="min-h-0 flex-1 overflow-auto bg-surface">
        {url ? (
          <button
            type="button"
            onClick={() => setActual((a) => !a)}
            aria-label={actual ? "Fit to the window" : "Actual size"}
            className={cx("flex min-h-full min-w-full p-4 md:p-6", actual ? "cursor-zoom-out items-start justify-start" : "cursor-zoom-in items-center justify-center")}
          >
            <img
              src={url}
              alt={artifact.title || artifact.path}
              onLoad={(e) => setSize({ w: e.currentTarget.naturalWidth, h: e.currentTarget.naturalHeight })}
              className={cx("block", actual ? "max-w-none" : "max-h-full max-w-full object-contain")}
            />
          </button>
        ) : (
          <Loading />
        )}
      </div>
    </Frame>
  );
}

function PdfView() {
  const { projectId, artifact, Frame } = useEnv();
  const view = useViewUrl(projectId);
  const url = view?.(artifact.path, artifact.hash) ?? null;
  return (
    <Frame actions={<NewTab url={url} />}>
      {url ? <iframe title={artifact.title || artifact.path} src={url} referrerPolicy="no-referrer" className="min-h-0 w-full flex-1 bg-surface" /> : <Loading />}
    </Frame>
  );
}

function MediaView() {
  const { projectId, artifact, Frame } = useEnv();
  const view = useViewUrl(projectId);
  const url = view?.(artifact.path, artifact.hash) ?? null;
  return (
    <Frame actions={<NewTab url={url} />}>
      <div className="flex min-h-0 flex-1 items-center justify-center bg-surface p-4 md:p-6">
        {!url ? (
          <Loading />
        ) : artifact.kind === "video" ? (
          <video src={url} controls preload="metadata" className="max-h-full max-w-full" />
        ) : (
          <audio src={url} controls preload="metadata" className="w-full max-w-xl" />
        )}
      </div>
    </Frame>
  );
}

function OtherView() {
  const { projectId, artifact, Frame } = useEnv();
  const [busy, setBusy] = useState(false);
  return (
    <Frame>
      <div className="flex flex-col items-start gap-3 p-4 md:p-8">
        <KindGlyph kind={artifact.kind} size={32} className="text-faint" />
        <p className="text-sm text-muted">
          {KIND_LABEL[artifact.kind]} of {formatSize(artifact.size)}. Turnout can't show this kind of file; download it to open it on your computer.
        </p>
        <Button
          size="sm"
          busy={busy}
          onClick={async () => {
            setBusy(true);
            await downloadArtifact(projectId, artifact.path).catch((e) => notify("error", errorMessage(e)));
            setBusy(false);
          }}
        >
          Download
        </Button>
      </div>
    </Frame>
  );
}
