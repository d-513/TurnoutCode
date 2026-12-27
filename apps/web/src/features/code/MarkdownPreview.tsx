// A Markdown file in the workbench: Source, Preview, or both side by side. The preview is the chat's renderer
// (`blocks/Markdown.tsx`) with links and images that mean this branch's files. Nothing is fetched from anywhere
// but the Hub (or this computer's local view): images come through the same call that reads files.
import { useEffect, useMemo, useRef, useState, type MouseEvent, type ReactNode } from "react";
import type { Components } from "react-markdown";
import { api } from "../../api/client";
import { Segmented, cx } from "../../components/ui";
import { useMedia } from "../../lib/media";
import { Markdown } from "../blocks/Markdown";
import { keys, mod } from "./keys";
import { chooseView, chosenView, defaultView, isSvg, resolveLink, showFrontMatter, slugs, svgUrl, type View } from "./markdown";
import { useLoad } from "./parts";
import type { Ref } from "./buffers";

type Where = { projectId: string; branch: string; ref: Ref };

export const PREVIEW_KEY = "Mod+Alt+V";

/** What the toggle's keys do: back to the source from either view, else to the preview. */
const toggled = (v: View): View => (v === "source" ? "preview" : "source");

function RepoImage({ where, path, alt }: { where: Where; path: string; alt?: string }) {
  const svg = isSvg(path);
  const file = useLoad(svg ? `${where.ref}\n${path}` : null, 0, () =>
    api.codeFile(where.projectId, { branch: where.branch, version: where.ref }, path).catch(() => null),
  );
  const text = file.data?.text;
  // The Hub sends text, not bytes: a picture that isn't text is named, not shown.
  if (typeof text !== "string") return <span className="text-faint">{alt || path}</span>;
  return <img src={svgUrl(text)} alt={alt ?? path} className="inline-block max-w-full rounded-lg border border-line-soft bg-pane align-top" />;
}

function Preview({
  text,
  path,
  where,
  known,
  open,
}: {
  text: string;
  path: string;
  where: Where;
  known?: (path: string) => boolean;
  open: (path: string) => void;
}) {
  const box = useRef<HTMLDivElement>(null);
  const shown = useMemo(() => showFrontMatter(text), [text]);
  const components = useMemo<Components>(() => {
    const goTo = (id: string) => {
      const heads = [...(box.current?.querySelectorAll("h1, h2, h3, h4, h5, h6") ?? [])];
      const at = slugs(heads.map((h) => h.textContent ?? "")).indexOf(id.toLowerCase());
      heads[at]?.scrollIntoView({ block: "start" });
    };
    return {
      a: ({ href, children }) => {
        const t = resolveLink(href, path);
        if (t.kind === "external")
          return (
            <a href={t.href} target="_blank" rel="noreferrer">
              {children}
            </a>
          );
        if (t.kind === "anchor")
          return (
            <a
              href={`#${t.id}`}
              onClick={(e: MouseEvent) => {
                e.preventDefault();
                goTo(t.id);
              }}
            >
              {children}
            </a>
          );
        if (t.kind === "file" && known?.(t.path) !== false)
          return (
            <a
              href={t.path}
              title={t.path}
              onClick={(e: MouseEvent) => {
                e.preventDefault();
                open(t.path);
              }}
            >
              {children}
            </a>
          );
        return <span title={t.kind === "file" ? `${t.path} isn't in this version` : href}>{children}</span>;
      },
      img: ({ src, alt }) => {
        const t = resolveLink(typeof src === "string" ? src : undefined, path);
        if (t.kind === "file" && known?.(t.path) !== false) return <RepoImage where={where} path={t.path} alt={alt} />;
        // Pictures from other sites are never loaded; the reader may follow the link.
        if (t.kind === "external")
          return (
            <a href={t.href} target="_blank" rel="noreferrer">
              {alt || t.href}
            </a>
          );
        return <span className="text-faint">{alt}</span>;
      },
    };
  }, [path, where.projectId, where.branch, where.ref, known, open]);
  return (
    <div ref={box} data-testid="md-preview" className="mx-auto w-full max-w-[46rem] px-6 py-6 text-[15px] leading-[1.65] max-md:px-4">
      <Markdown text={shown} components={components} className="prose-doc" />
    </div>
  );
}

/**
 * Wraps the editor of a Markdown file. `source` is the editor, drawn only while the source is shown; `readOnly` decides
 * what the file opens in when its view was never chosen.
 */
export function MarkdownFrame({
  where,
  path,
  text,
  readOnly,
  source,
  known,
  open,
}: {
  where: Where;
  path: string;
  text: string;
  readOnly: boolean;
  source: ReactNode;
  known?: (path: string) => boolean;
  open: (path: string) => void;
}) {
  const wide = useMedia("(width >= 64rem)");
  const [chosen, setChosen] = useState<{ path: string; view: View } | null>(null);
  const stored = useMemo(() => chosenView(localStorage, where.projectId, path), [where.projectId, path]);
  const asked = chosen?.path === path ? chosen.view : stored;
  const view = defaultView(readOnly, asked);
  const shown = view === "both" && !wide ? "preview" : view;
  const choose = (v: View) => {
    setChosen({ path, view: v });
    chooseView(localStorage, where.projectId, path, v);
  };
  const latest = useRef({ shown, choose });
  latest.current = { shown, choose };
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!mod(e) || !e.altKey || e.shiftKey || e.code !== "KeyV") return;
      e.preventDefault();
      e.stopPropagation();
      latest.current.choose(toggled(latest.current.shown));
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);
  return (
    <>
      <div className="flex h-10 shrink-0 items-center gap-2 border-b border-line-soft bg-pane px-3 pointer-coarse:h-auto pointer-coarse:py-1">
        <Segmented
          label="View"
          value={shown}
          onChange={choose}
          options={[
            {
              value: "source",
              label: "Source",
              title: `Show the text (${keys(PREVIEW_KEY)})`,
            },
            {
              value: "preview",
              label: "Preview",
              title: `Show it as a document (${keys(PREVIEW_KEY)})`,
            },
            ...(wide ? [{ value: "both" as const, label: "Side by side" }] : []),
          ]}
        />
      </div>
      <div className="flex min-h-0 flex-1">
        {shown !== "preview" ? <div className="flex min-h-0 min-w-0 flex-1 flex-col">{source}</div> : null}
        <div className={cx("min-h-0 min-w-0 flex-1 overflow-auto bg-bg", shown === "source" && "hidden", shown === "both" && "border-l border-line-soft")}>
          {shown !== "source" ? <Preview text={text} path={path} where={where} known={known} open={open} /> : null}
        </div>
      </div>
    </>
  );
}
