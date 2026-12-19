// Files as a ruled list: the newest first when nothing is open ("Recent"), or what is in one folder.
import { useMemo, useState } from "react";
import type { Artifact, ProjectId } from "../../bindings";
import { href } from "../../lib/router";
import { relativeTime } from "../../lib/format";
import { cx } from "../../components/ui";
import { baseName, dirName, formatSize, KIND_GROUPS, KIND_LABEL, type Folder } from "./files";
import { titleOf, useAuthor } from "./Frame";
import { FileIcon } from "../code/FileIcon";
import { KindGlyph } from "./glyphs";
import { BranchName } from "../../components/BranchName";

const PAGE = 100;

/** Newest first, with a choice of kinds (only those there are). */
export function Recent({ projectId, files, query }: { projectId: ProjectId; files: Artifact[]; query: string }) {
  const [group, setGroup] = useState("all");
  const [shown, setShown] = useState(PAGE);
  const groups = useMemo(() => KIND_GROUPS.filter((g) => files.some((a) => g.kinds.includes(a.kind))), [files]);
  const kinds = groups.find((g) => g.id === group)?.kinds;
  const list = useMemo(() => files.filter((a) => !kinds || kinds.includes(a.kind)).sort((a, b) => b.updated_at - a.updated_at), [files, kinds]);
  return (
    <section aria-label="Recent">
      {groups.length > 1 ? (
        <nav aria-label="Kinds" className="scrollbar-none -mx-1 mb-1 flex items-center gap-1 overflow-x-auto">
          {[{ id: "all", label: "All" }, ...groups].map((g) => (
            <button
              key={g.id}
              type="button"
              aria-pressed={group === g.id || (g.id === "all" && !kinds)}
              onClick={() => setGroup(g.id)}
              className={cx(
                "relative inline-flex h-8 shrink-0 items-center px-1.5 text-sm font-medium transition-colors pointer-coarse:h-11",
                group === g.id || (g.id === "all" && !kinds) ? "text-fg" : "text-muted hover:text-fg",
              )}
            >
              {g.label}
              {group === g.id || (g.id === "all" && !kinds) ? <span className="absolute inset-x-1.5 bottom-0 h-0.5 bg-fg" /> : null}
            </button>
          ))}
        </nav>
      ) : null}
      {list.length ? (
        <ul className="divide-y divide-line-soft border-y border-line">
          {list.slice(0, shown).map((a) => (
            <FileRow key={a.path} projectId={projectId} artifact={a} />
          ))}
        </ul>
      ) : (
        <p className="border-y border-line py-3 text-sm text-muted">{query ? "No file has that in its name or title." : "No files of this kind."}</p>
      )}
      {list.length > shown ? (
        <button type="button" onClick={() => setShown((n) => n + PAGE)} className="mt-2 h-8 text-sm text-muted hover:text-fg">
          Show {Math.min(PAGE, list.length - shown)} more
        </button>
      ) : null}
    </section>
  );
}

/** What is in one folder: folders first, then files, by name. */
export function FolderContents({ projectId, folder }: { projectId: ProjectId; folder: Folder }) {
  if (!folder.dirs.length && !folder.files.length) return <p className="border-y border-line py-3 text-sm text-muted">This folder is empty. It is kept only in this window until a file is put in it.</p>;
  return (
    <ul className="divide-y divide-line-soft border-y border-line">
      {folder.dirs.map((d) => (
        <li key={d.path}>
          <a
            href={href({ name: "artifacts", projectId, path: d.path })}
            className="flex min-h-12 items-center gap-3 px-1 py-2 text-sm transition-colors hover:bg-fg/[0.04]"
          >
            <FileIcon path={d.path} kind="folder" className="shrink-0" />
            <span className="min-w-0 flex-1 truncate font-medium text-fg">{d.name}</span>
            <span className="shrink-0 text-xs text-faint tabular-nums">
              {d.count} {d.count === 1 ? "file" : "files"}, {formatSize(d.size)}
            </span>
          </a>
        </li>
      ))}
      {folder.files.map((a) => (
        <FileRow key={a.path} projectId={projectId} artifact={a} inFolder />
      ))}
    </ul>
  );
}

function FileRow({ projectId, artifact: a, inFolder = false }: { projectId: ProjectId; artifact: Artifact; inFolder?: boolean }) {
  const { chat, branch } = useAuthor(projectId, a);
  const name = baseName(a.path);
  const title = titleOf(a);
  // The title is the first line; the path says where, unless the title already is the name.
  const where = inFolder ? (title === name ? "" : name) : title === name ? dirName(a.path) : a.path;
  return (
    <li>
      <a href={href({ name: "artifacts", projectId, path: a.path })} className="group flex items-start gap-3 px-1 py-2.5 transition-colors hover:bg-fg/[0.04]">
        {a.kind === "plan" ? <KindGlyph kind="plan" className="mt-0.5 shrink-0 text-faint group-hover:text-muted" /> : <FileIcon path={a.path} className="mt-0.5 shrink-0" />}
        <span className="min-w-0 flex-1">
          <span className="flex items-baseline gap-3">
            <span className="min-w-0 flex-1 truncate text-sm font-medium text-fg">{title}</span>
            <span className="shrink-0 text-xs text-faint max-sm:hidden">{KIND_LABEL[a.kind]}</span>
            <time className="w-16 shrink-0 text-right text-xs text-faint tabular-nums" dateTime={new Date(a.updated_at).toISOString()} title={new Date(a.updated_at).toLocaleString()}>
              {relativeTime(a.updated_at)}
            </time>
          </span>
          <span className="mt-0.5 flex items-baseline gap-3 text-xs text-faint">
            <span className="min-w-0 flex-1 truncate">
              {where ? (
                <>
                  <span className="font-mono">{where}</span>,{" "}
                </>
              ) : null}
              {where ? "by" : "By"}{" "}
              {chat ? (
                <>
                  <span className="text-muted">{chat.title}</span>
                  {branch ? (
                    <>
                      {" "}
                      on <BranchName inline name={branch} />
                    </>
                  ) : null}
                </>
              ) : (
                "you"
              )}
            </span>
            <span className="w-16 shrink-0 text-right tabular-nums">{formatSize(a.size)}</span>
          </span>
        </span>
      </a>
    </li>
  );
}
