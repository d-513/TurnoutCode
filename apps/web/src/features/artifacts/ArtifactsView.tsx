// The Artifacts page (`#/projects/:id/artifacts?path=`): the project's shared folder. The tree on the left,
// on the right the file that is open, a folder's contents, or the newest files. On phones one of the two.
import { createContext, useContext, useEffect, useMemo, useState, type DragEvent, type ReactNode } from "react";
import type { ProjectId } from "../../bindings";
import { errorMessage } from "../../api/client";
import { copyText } from "../../lib/clipboard";
import { href, navigate } from "../../lib/router";
import { notify } from "../../store/app";
import { PageHeader } from "../../components/Layout";
import { Button, cx, EmptyState, IconButton, Menu, Segmented, Tooltip, type MenuItem } from "../../components/ui";
import { IconSidebar } from "../../components/icons";
import { SearchInput } from "../../components/form";
import { addFolder, deleteArtifact, downloadArtifact, moveArtifact, useArtifacts, useOpenFolders, writeArtifact } from "./data";
import { Confirm, NameDialog, SendToChat, upload, UploadDialog } from "./dialogs";
import { editOnOpen, Loading } from "./Documents";
import { FolderContents, Recent } from "./FileList";
import { baseName, buildTree, dirName, findFolder, formatSize, isUnder, joinPath, kindOf, matches, UPLOADS_DIR, type Folder, type Row } from "./files";
import { FolderTree, readDrop, takeDrop, type Drop } from "./FolderTree";
import { Byline, EnvProvider, titleOf, useEnv, type Env, type FrameProps } from "./Frame";
import { IconNewFile, IconNewFolder, IconUpload } from "./glyphs";
import { useMedia } from "../../lib/media";
import { ArtifactBody } from "./Viewer";

type Dialog =
  | { kind: "new-file" | "new-folder" | "upload"; dir: string }
  | { kind: "rename" | "delete"; path: string; folder: boolean }
  | { kind: "send"; path: string };

const at = (projectId: ProjectId, path?: string) => href({ name: "artifacts", projectId, ...(path ? { path } : {}) });
const SIDEBAR_KEY = "turnout.artifacts.sidebar.open";

function useArtifactsSidebar(): [boolean, () => void] {
  const [open, setOpen] = useState(() => {
    try {
      return localStorage.getItem(SIDEBAR_KEY) !== "0";
    } catch {
      return true;
    }
  });
  const toggle = () =>
    setOpen((v) => {
      const next = !v;
      try {
        localStorage.setItem(SIDEBAR_KEY, next ? "1" : "0");
      } catch {
        /* storage unavailable */
      }
      return next;
    });
  return [open, toggle];
}

/** What the page's frame needs besides the file: its menu. */
const PageContext = createContext<{ menu: (path: string) => MenuItem[] }>({ menu: () => [] });

export function ArtifactsView({ projectId, path }: { projectId: ProjectId; path?: string }) {
  const entry = useArtifacts(projectId);
  const files = useMemo(() => entry.list?.files ?? [], [entry.list]);
  const [query, setQuery] = useState("");
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const [phoneTab, setPhoneTab] = useState<"recent" | "folders">("recent");
  const [dragging, setDragging] = useState(false);
  const phone = useMedia("(width < 48rem)");
  const [treeOpen, toggleTree] = useArtifactsSidebar();
  const [open, toggle, reveal] = useOpenFolders(projectId);

  const found = useMemo(() => (query.trim() ? files.filter((a) => matches(a, query)) : files), [files, query]);
  const all = useMemo(() => buildTree(files, entry.folders), [files, entry.folders]);
  const shown = useMemo(() => (query.trim() ? buildTree(found) : all), [found, all, query]);
  const artifact = path ? files.find((a) => a.path === path) : undefined;
  const folder = path && !artifact ? findFolder(all, path) : null;
  const taken = useMemo(() => new Set([...files.map((a) => a.path), ...entry.folders, ...folderPaths(all)]), [files, entry.folders, all]);
  /** Where new files go: the open folder, or the open file's. */
  const here = folder ? folder.path : artifact ? dirName(artifact.path) : "";

  useEffect(() => {
    if (path) reveal([path]);
  }, [path]);

  const select = (p?: string) => navigate({ name: "artifacts", projectId, ...(p ? { path: p } : {}) });

  const drop = async (dir: string, what: Drop) => {
    if ("files" in what) {
      const { paths } = await upload(projectId, dir, what.files);
      if (paths.length === 1) select(paths[0]);
      return;
    }
    const to = joinPath(dir, baseName(what.path));
    if (to === what.path || isUnder(dir, what.path)) return;
    if (taken.has(to)) return notify("error", `There already is a “${baseName(to)}” in ${dir || "the top folder"}.`);
    await moved(what.path, to);
  };

  const moved = async (from: string, to: string) => {
    try {
      await moveArtifact(projectId, from, to);
      if (path && isUnder(path, from)) select(to + path.slice(from.length));
    } catch (e) {
      notify("error", errorMessage(e));
    }
  };

  const menu = (p: string, isFolder: boolean): MenuItem[] =>
    isFolder
      ? [
          { label: "New file here…", onSelect: () => setDialog({ kind: "new-file", dir: p }) },
          { label: "New folder here…", onSelect: () => setDialog({ kind: "new-folder", dir: p }) },
          { label: "Upload here…", onSelect: () => setDialog({ kind: "upload", dir: p }) },
          "separator",
          { label: "Rename or move…", onSelect: () => setDialog({ kind: "rename", path: p, folder: true }) },
          { label: "Copy path", onSelect: () => void copyText(p) },
          "separator",
          { label: "Delete…", danger: true, onSelect: () => setDialog({ kind: "delete", path: p, folder: true }) },
        ]
      : [
          { label: "Send to a chat…", onSelect: () => setDialog({ kind: "send", path: p }) },
          { label: "Rename or move…", onSelect: () => setDialog({ kind: "rename", path: p, folder: false }) },
          { label: "Download", onSelect: () => void downloadArtifact(projectId, p).catch((e) => notify("error", errorMessage(e))) },
          { label: "Copy path", onSelect: () => void copyText(p) },
          "separator",
          { label: "Delete…", danger: true, onSelect: () => setDialog({ kind: "delete", path: p, folder: false }) },
        ];
  const page = useMemo(() => ({ menu: (p: string) => menu(p, false) }), [projectId]);

  // Files from the computer dropped anywhere else go to the open folder, or to uploads/.
  const pageDrop = {
    onDragOver: (e: DragEvent) => {
      if (readDrop(e) !== "files") return;
      e.preventDefault();
      setDragging(true);
    },
    onDragLeave: (e: DragEvent) => {
      if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setDragging(false);
    },
    onDrop: (e: DragEvent) => {
      setDragging(false);
      const what = takeDrop(e);
      if (!what || !("files" in what)) return;
      e.preventDefault();
      void drop(folder?.path ?? UPLOADS_DIR, what);
    },
  };

  const env = useMemo<Env | null>(
    () => (artifact ? { projectId, artifact, compact: false, Frame: PageFrame, open: (p) => select(p) } : null),
    [projectId, artifact],
  );

  const tree = (
    <aside aria-label="Folders" className={cx("flex min-h-0 flex-col md:w-72 md:shrink-0 md:border-r md:border-line-soft md:bg-pane", phone ? "flex-1" : "")}>
      <div className="flex h-11 shrink-0 items-center gap-1 pr-2 pl-4">
        <h2 className="min-w-0 flex-1 truncate text-xs font-semibold text-fg">Folders</h2>
        <IconButton label="New file" size="xs" onClick={() => setDialog({ kind: "new-file", dir: here })}>
          <IconNewFile size={14} />
        </IconButton>
        <IconButton label="New folder" size="xs" onClick={() => setDialog({ kind: "new-folder", dir: here })}>
          <IconNewFolder size={14} />
        </IconButton>
        <IconButton label="Upload files" size="xs" onClick={() => setDialog({ kind: "upload", dir: folder?.path ?? UPLOADS_DIR })}>
          <IconUpload size={14} />
        </IconButton>
        <IconButton label="Hide folders" size="xs" className="max-md:hidden" onClick={toggleTree}>
          <IconSidebar size={14} />
        </IconButton>
      </div>
      <div className="shrink-0 px-3 pb-2">
        <SearchInput aria-label="Search files" placeholder="Search names and titles" value={query} onValue={setQuery} />
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto">
        {entry.list ? (
          <FolderTree
            projectId={projectId}
            root={shown}
            open={open}
            selected={path}
            filtered={!!query.trim()}
            onToggle={(p) => toggle(p)}
            // Opening folders to get to a file doesn't close the file that is shown.
            onSelectFolder={(p) => !phone && !artifact && select(p)}
            onDrop={(dir, what) => void drop(dir, what)}
            menuFor={(r: Row) => menu(r.path, !!r.folder)}
          />
        ) : entry.error ? null : (
          <Loading />
        )}
      </div>
      {entry.list ? (
        <p className="shrink-0 border-t border-line px-4 py-2 text-xs text-faint tabular-nums">
          {all.count} {all.count === 1 ? "file" : "files"}, {formatSize(entry.list.bytes)}
        </p>
      ) : null}
    </aside>
  );

  let main: ReactNode;
  if (entry.error && !entry.list) main = <Pad><EmptyState title="Couldn't load the artifacts" description={entry.error} action={<Button onClick={() => location.reload()}>Reload</Button>} /></Pad>;
  else if (!entry.list) main = <Loading />;
  else if (artifact && env)
    main = (
      <PageContext value={page}>
        <EnvProvider value={env}>
          <ArtifactBody key={artifact.path} />
        </EnvProvider>
      </PageContext>
    );
  else if (folder)
    main = (
      <FolderPage
        projectId={projectId}
        folder={folder}
        menu={menu(folder.path, true)}
        onUpload={() => setDialog({ kind: "upload", dir: folder.path })}
        onNewFile={() => setDialog({ kind: "new-file", dir: folder.path })}
      />
    );
  else if (path) main = <Pad><EmptyState title="This file is gone" description={<>Nothing is at <span className="font-mono">{path}</span> any more: it was deleted, moved or renamed.</>} action={<Button onClick={() => select()}>Show recent files</Button>} /></Pad>;
  else if (!files.length && !entry.folders.length)
    main = (
      <Pad>
        <EmptyState
          title="Nothing here yet"
          description={
            <>
              Agents put plans, notes, reports, diagrams and pages here, and files you attach to a message land in <span className="font-mono">{UPLOADS_DIR}/</span>. Every chat of this project can read
              them, on every node.
            </>
          }
          action={
            <Button variant="primary" onClick={() => setDialog({ kind: "upload", dir: UPLOADS_DIR })}>
              Upload files
            </Button>
          }
        />
      </Pad>
    );
  else
    main = (
      <Pad>
        <h2 className="mb-3 text-base font-semibold text-fg">{query.trim() ? "Found" : "Recent"}</h2>
        <Recent projectId={projectId} files={found} query={query} />
      </Pad>
    );

  const showTree = phone ? !path && phoneTab === "folders" : treeOpen;
  const showMain = !phone || !!path || phoneTab === "recent";

  return (
    <div {...pageDrop} className="relative flex h-full min-h-0 flex-col md:flex-row">
      <PageHeader
        title="Artifacts"
        actions={
          <>
            {!treeOpen ? (
              <Tooltip content="Show folders" side="bottom" className="max-md:hidden">
                <IconButton label="Show folders" tooltip={false} size="sm" onClick={toggleTree}>
                  <IconSidebar size={15} />
                </IconButton>
              </Tooltip>
            ) : null}
            <Button size="sm" className="max-md:hidden" onClick={() => setDialog({ kind: "upload", dir: folder?.path ?? UPLOADS_DIR })}>
              Upload
            </Button>
            <IconButton label="Upload files" className="md:hidden" onClick={() => setDialog({ kind: "upload", dir: folder?.path ?? UPLOADS_DIR })}>
              <IconUpload size={16} />
            </IconButton>
          </>
        }
      />
      {phone && !path ? (
        <div className="flex shrink-0 justify-center px-4 pt-3 pb-1">
          <Segmented<"recent" | "folders">
            label="Show"
            value={phoneTab}
            onChange={setPhoneTab}
            className="w-full"
            options={[
              { value: "recent", label: "Recent" },
              { value: "folders", label: "Folders" },
            ]}
          />
        </div>
      ) : null}
      {showTree ? tree : null}
      {showMain ? <section className="flex min-h-0 min-w-0 flex-1 flex-col">{main}</section> : null}
      {dragging ? (
        <div className="pointer-events-none absolute inset-2 z-20 flex items-end justify-center rounded-lg outline-2 outline-fg -outline-offset-2">
          <p className="mb-6 rounded-md bg-overlay px-3 py-2 text-sm text-fg shadow-pop">
            Drop to upload into <span className="font-mono">{folder?.path ?? UPLOADS_DIR}/</span>
          </p>
        </div>
      ) : null}
      {dialog ? <Dialogs projectId={projectId} dialog={dialog} taken={taken} path={path} onMoved={moved} onClose={() => setDialog(null)} /> : null}
    </div>
  );
}

function folderPaths(f: Folder): string[] {
  return f.dirs.flatMap((d) => [d.path, ...folderPaths(d)]);
}

function Pad({ children }: { children: ReactNode }) {
  return (
    <div className="min-h-0 flex-1 overflow-y-auto">
      <div className="mx-auto w-full max-w-6xl px-4 py-5 md:px-8 md:py-7">{children}</div>
    </div>
  );
}

function Dialogs({ projectId, dialog: d, taken, path, onMoved, onClose }: { projectId: ProjectId; dialog: Dialog; taken: ReadonlySet<string>; path?: string; onMoved: (from: string, to: string) => Promise<void>; onClose: () => void }) {
  const open = (p?: string) => navigate({ name: "artifacts", projectId, ...(p ? { path: p } : {}) });
  switch (d.kind) {
    case "new-file":
      return (
        <NameDialog
          title="New file"
          action="Create"
          initial={joinPath(d.dir, "untitled.md")}
          taken={taken}
          hint="The ending says what it is: .md for notes, plans/….md for a plan, .html, .excalidraw, .csv, …"
          onDone={async (p) => {
            const kind = kindOf(p);
            const text = kind === "markdown" || kind === "plan" ? `# ${baseName(p).replace(/\.[^.]+$/, "")}\n\n` : kind === "whiteboard" ? '{"type":"excalidraw","version":2,"elements":[]}\n' : "";
            await writeArtifact(projectId, p, text, null);
            editOnOpen(p);
            open(p);
          }}
          onClose={onClose}
        />
      );
    case "new-folder":
      return (
        <NameDialog
          title="New folder"
          action="Create"
          initial={joinPath(d.dir, "new folder")}
          taken={taken}
          hint="It is kept only in this window until a file is put in it."
          onDone={(p) => {
            addFolder(projectId, p);
            open(p);
          }}
          onClose={onClose}
        />
      );
    case "upload":
      return <UploadDialog projectId={projectId} dir={d.dir} onDone={(paths) => paths.length === 1 && open(paths[0])} onClose={onClose} />;
    case "rename":
      return <NameDialog title={d.folder ? "Rename or move folder" : "Rename or move"} action="Save" initial={d.path} taken={taken} hint="A different folder in the path moves it there." onDone={(to) => onMoved(d.path, to)} onClose={onClose} />;
    case "send":
      return <SendToChat projectId={projectId} path={d.path} onClose={onClose} />;
    case "delete":
      return (
        <Confirm
          title={d.folder ? `Delete ${baseName(d.path)}/?` : `Delete ${baseName(d.path)}?`}
          action="Delete"
          danger
          onConfirm={async () => {
            await deleteArtifact(projectId, d.path, d.folder);
            if (path && isUnder(path, d.path)) open(dirName(d.path) || undefined);
          }}
          onClose={onClose}
        >
          {d.folder ? "The folder and everything in it are" : "It is"} deleted for every chat and node of this project. There is no history to bring {d.folder ? "them" : "it"} back from.
        </Confirm>
      );
  }
}

/** Header of a file on the page: where it is, its name, who wrote it, and what can be done. */
function PageFrame({ actions, note, children }: FrameProps) {
  const { projectId, artifact } = useEnv();
  const { menu } = useContext(PageContext);
  return (
    <>
      <header className="flex shrink-0 flex-wrap items-end gap-x-4 gap-y-2 border-b border-line px-4 py-3 md:px-8">
        <div className="min-w-0 flex-1 basis-64">
          <Crumbs projectId={projectId} path={artifact.path} />
          <h2 className="truncate text-lg font-semibold text-fg">{titleOf(artifact)}</h2>
          <Byline projectId={projectId} artifact={artifact} />
        </div>
        <div className="flex shrink-0 flex-wrap items-center gap-2">
          {actions}
          <Menu items={menu(artifact.path)} label={`More for ${baseName(artifact.path)}`} />
        </div>
      </header>
      {note}
      <div className="flex min-h-0 flex-1 flex-col">{children}</div>
    </>
  );
}

/** `Artifacts / plans / login.md`: each folder leads to its contents. */
function Crumbs({ projectId, path }: { projectId: ProjectId; path: string }) {
  const parts = path.split("/");
  return (
    <nav aria-label="Path" className="flex min-w-0 items-center overflow-hidden text-xs whitespace-nowrap text-faint">
      <a href={at(projectId)} className="shrink-0 hover:text-fg">
        Artifacts
      </a>
      {parts.map((p, i) => {
        const last = i === parts.length - 1;
        return (
          <span key={i} className={cx("flex items-center font-mono", last ? "min-w-0" : "shrink-0")}>
            <span aria-hidden className="px-1 text-ghost">
              /
            </span>
            {last ? (
              <span className="truncate text-muted">{p}</span>
            ) : (
              <a href={at(projectId, parts.slice(0, i + 1).join("/"))} className="hover:text-fg">
                {p}
              </a>
            )}
          </span>
        );
      })}
    </nav>
  );
}

function FolderPage({ projectId, folder, menu, onUpload, onNewFile }: { projectId: ProjectId; folder: Folder; menu: MenuItem[]; onUpload: () => void; onNewFile: () => void }) {
  return (
    <>
      <header className="flex shrink-0 flex-wrap items-end gap-x-4 gap-y-2 border-b border-line px-4 py-3 md:px-8">
        <div className="min-w-0 flex-1 basis-64">
          <Crumbs projectId={projectId} path={folder.path} />
          <h2 className="truncate font-mono text-lg font-semibold text-fg">{folder.name}/</h2>
          <p className="text-xs text-muted tabular-nums">
            {folder.count} {folder.count === 1 ? "file" : "files"}, {formatSize(folder.size)}
          </p>
        </div>
        <div className="flex shrink-0 items-center gap-2">
          <Button size="sm" onClick={onNewFile}>
            New file
          </Button>
          <Button size="sm" onClick={onUpload}>
            Upload here
          </Button>
          <Menu items={menu} label={`More for ${folder.name}`} />
        </div>
      </header>
      <Pad>
        <FolderContents projectId={projectId} folder={folder} />
      </Pad>
    </>
  );
}
