// What the chat needs to know about the project's artifacts: the list (titles, kinds), and a look into single files.
// Loaded when first asked for, again when the Hub announces a newer version (`artifactRevs`).
import { useEffect } from "react";
import type { Artifact, ArtifactList, ProjectId } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { useApp } from "../../store/app";
import { createStore, useStore } from "../../store/store";
import { preview, READABLE } from "./attach";

/** `asked`: the newest version that was asked for (or failed), so that nothing is asked for twice. */
type Listed = { list: ArtifactList | null; error: string | null; asked: number };
const lists = createStore<Record<ProjectId, Listed>>({});
const NONE: Listed = { list: null, error: null, asked: -1 };

/** Test helper. */
export const resetArtifactFiles = () => {
  lists.set({});
  looks.clear();
};

function load(id: ProjectId, version: number) {
  if ((lists.get()[id] ?? NONE).asked >= version) return;
  lists.set((s) => ({ ...s, [id]: { ...(s[id] ?? NONE), asked: version } }));
  api.listArtifacts(id).then(
    (list) => lists.set((s) => ({ ...s, [id]: { list, error: null, asked: Math.max(s[id]?.asked ?? -1, list.version) } })),
    (e) => lists.set((s) => ({ ...s, [id]: { ...(s[id] ?? NONE), error: errorMessage(e) } })),
  );
}

/** The project's artifacts, kept up to date while something shows them. */
export function useArtifacts(id: ProjectId): Listed {
  const announced = useApp((s) => s.artifactRevs[id] ?? 0);
  const listed = useStore(lists, (s) => s[id] ?? NONE);
  useEffect(() => load(id, announced), [id, announced]);
  return listed;
}

/** A file the user just wrote: known at once, before the Hub's announcement comes. */
export function remember(id: ProjectId, file: Artifact) {
  lists.set((s) => {
    const list = s[id]?.list;
    if (!list) return s;
    const files = [...list.files.filter((f) => f.path !== file.path), file].sort((a, b) => (a.path < b.path ? -1 : 1));
    return { ...s, [id]: { ...s[id], list: { ...list, files } } };
  });
}

export const findArtifact = (list: ArtifactList | null, path: string): Artifact | undefined => list?.files.find((f) => f.path === path);

/** What a file shows of itself on the track: the first lines of text, or the picture. */
export type Look = { title: string | null; lines: string[] } | { image: string };

const looks = new Map<string, Promise<Look | null>>();

/** Fetched once per version of the file. */
export function look(id: ProjectId, file: Artifact): Promise<Look | null> {
  const key = `${id}\n${file.path}\n${file.hash}`;
  let found = looks.get(key);
  if (!found) {
    found = api.artifactFile(id, file.path).then(
      async (blob) => {
        if (file.kind === "image") return { image: URL.createObjectURL(blob) };
        if (!READABLE.includes(file.kind)) return null;
        return preview(await blob.slice(0, 4096).text());
      },
      () => {
        looks.delete(key);
        return null;
      },
    );
    looks.set(key, found);
  }
  return found;
}
