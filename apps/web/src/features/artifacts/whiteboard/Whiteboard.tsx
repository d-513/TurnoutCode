// A diagram the user can read and edit: Excalidraw, drawn crisp and in Turnout's ink. Loaded lazily with everything it
// needs; fonts come from us (`/excalidraw/`, copied by vite.config.ts), never from elsewhere.
//
// Saving: the board saves itself a second after the last change (`onSave` gets a whole `.excalidraw` file, also for a
// Mermaid source). Only what the user does makes it dirty, not what Excalidraw adjusts on load. When the file changes
// elsewhere, a clean board follows; a dirty one keeps the user's work and asks which to keep.
import { useCallback, useEffect, useRef, useState, useSyncExternalStore, type ReactNode } from "react";
import { CaptureUpdateAction, convertToExcalidrawElements, Excalidraw, getCommonBounds, hashElementsVersion, MainMenu, restoreElements, THEME } from "@excalidraw/excalidraw";
import type { AppState, BinaryFiles, ExcalidrawImperativeAPI, ExcalidrawInitialDataState, NormalizedZoomValue } from "@excalidraw/excalidraw/types";
import type { ExcalidrawElement } from "@excalidraw/excalidraw/element/types";
import "@excalidraw/excalidraw/index.css";
import "./whiteboard.css";
import { bindArrows, FONT, freeCrossingArrows, fromMermaid, PAPER, parseExcalidraw, serializeBoard, type Board, type DiagramFormat } from "../../../lib/diagram";
import { Button } from "../../../components/ui";
import { CodeBlock } from "../../blocks/Markdown";
import { mermaidConfig } from "./theme";

declare global {
  interface Window {
    EXCALIDRAW_ASSET_PATH?: string | string[];
  }
}
// Read when Excalidraw first needs a font, so setting it here is early enough.
window.EXCALIDRAW_ASSET_PATH = "/excalidraw/";

export interface WhiteboardProps {
  source: string;
  format: "excalidraw" | "mermaid";
  readOnly?: boolean;
  onSave?(excalidrawJson: string): void | Promise<void>;
  onDirty?(dirty: boolean): void;
}

const SAVE_AFTER_MS = 1000;
/** 16px text stays at least 10px on screen. */
const MIN_FIT_ZOOM = 0.65;

/** What a new element looks like: the same as the agents' ones. */
const APP_STATE: Partial<AppState> = {
  viewBackgroundColor: PAPER,
  currentItemRoughness: 0,
  currentItemFontFamily: FONT.sans,
  currentItemFontSize: 16,
  currentItemStrokeWidth: 1,
  currentItemRoundness: "sharp",
  exportBackground: true,
  exportWithDarkMode: false,
};

type Scene = { elements: readonly ExcalidrawElement[]; files: BinaryFiles; notes: string[] };

function fromBoard(board: Board): Scene {
  const converted = convertToExcalidrawElements(board.skeletons as never, { regenerateIds: false });
  const all = freeCrossingArrows(bindArrows([...board.full, ...converted] as unknown as (Record<string, unknown> & { id: string })[], board.bindings));
  return { elements: restoreElements(all as never, null, { repairBindings: true }), files: board.files as BinaryFiles, notes: board.notes };
}

async function build(source: string, format: DiagramFormat): Promise<Scene> {
  if (format === "mermaid") {
    const [{ parseMermaidToExcalidraw }, { default: mermaid }] = await Promise.all([import("@excalidraw/mermaid-to-excalidraw"), import("mermaid")]);
    // Colours are taken from the drawing, so it is drawn in ours (light: Excalidraw inverts for dark). The converter
    // only configures Mermaid when its own settings change, and chats may have configured it their way meanwhile.
    const config = mermaidConfig(false);
    mermaid.initialize(config);
    const { elements, files } = await parseMermaidToExcalidraw(source, config as never);
    return fromBoard(fromMermaid(elements, (files ?? {}) as Record<string, unknown>));
  }
  const parsed = parseExcalidraw(source);
  if (!parsed.ok) throw new Error(parsed.error);
  return fromBoard(parsed.board);
}

const message = (e: unknown) => (e instanceof Error ? e.message : String(e)).replace(/^Error: /, "");

const DARK = "(prefers-color-scheme: dark)";
function useDark(): boolean {
  return useSyncExternalStore(
    (on) => {
      const mq = window.matchMedia(DARK);
      mq.addEventListener("change", on);
      return () => mq.removeEventListener("change", on);
    },
    () => window.matchMedia(DARK).matches,
  );
}

export default function Whiteboard({ source, format, readOnly = false, onSave, onDirty }: WhiteboardProps) {
  const dark = useDark();
  const [initial, setInitial] = useState<ExcalidrawInitialDataState | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notes, setNotes] = useState<string[]>([]);
  const [showNotes, setShowNotes] = useState(false);
  const [incoming, setIncoming] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);

  const api = useRef<ExcalidrawImperativeAPI | null>(null);
  /** The text the board shows: as loaded, or as we saved it. Our own save coming back as `source` changes nothing. */
  const shown = useRef<string | null>(null);
  const baseline = useRef(0);
  const touched = useRef(false);
  const dirtyRef = useRef(false);
  const incomingRef = useRef<string | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);
  const loads = useRef(0);
  const shownFirst = useRef(false);
  const props = useRef({ onSave, onDirty, readOnly });
  props.current = { onSave, onDirty, readOnly };

  const setDirty = useCallback((d: boolean) => {
    if (dirtyRef.current === d) return;
    dirtyRef.current = d;
    props.current.onDirty?.(d);
  }, []);
  const setIncomingBoth = (s: string | null) => {
    incomingRef.current = s;
    setIncoming(s);
  };

  /** Excalidraw measures text before its fonts are in; once they are, it is measured again. That is no edit. */
  const settleText = useCallback(async () => {
    // Excalidraw adds its font faces right after it shows a scene.
    await new Promise((r) => setTimeout(r));
    await document.fonts.ready;
    const a = api.current;
    if (!a || touched.current) return;
    const now = a.getSceneElementsIncludingDeleted();
    const measured = restoreElements(now, null, { refreshDimensions: true, repairBindings: true });
    const before = new Map(now.map((e) => [e.id, e]));
    const moved = measured.some((e) => {
      const b = before.get(e.id);
      return !b || b.width !== e.width || b.height !== e.height || b.x !== e.x || b.y !== e.y;
    });
    if (moved) a.updateScene({ elements: measured, captureUpdate: CaptureUpdateAction.NEVER });
  }, []);

  const load = useCallback(
    async (text: string) => {
      const n = ++loads.current;
      shown.current = text;
      try {
        const scene = await build(text, format);
        if (n !== loads.current) return;
        touched.current = false;
        setIncomingBoth(null);
        setNotes(scene.notes);
        setError(null);
        const a = api.current;
        if (a) {
          a.addFiles(Object.values(scene.files));
          a.updateScene({ elements: scene.elements, captureUpdate: CaptureUpdateAction.NEVER });
          a.history.clear();
          baseline.current = hashElementsVersion(a.getSceneElementsIncludingDeleted());
          void settleText();
        } else setInitial({ elements: scene.elements, files: scene.files, appState: APP_STATE });
        setDirty(false);
      } catch (e) {
        if (n !== loads.current) return;
        api.current = null;
        setInitial(null);
        setError(message(e));
        setDirty(false);
      }
    },
    [format, setDirty, settleText],
  );

  const save = useCallback(async () => {
    clearTimeout(timer.current);
    const a = api.current;
    const onSave = props.current.onSave;
    if (!a || !onSave || props.current.readOnly || incomingRef.current !== null) return;
    const elements = a.getSceneElementsIncludingDeleted();
    const version = hashElementsVersion(elements);
    const json = serializeBoard(elements as never, a.getFiles() as never);
    shown.current = json;
    try {
      await onSave(json);
      setSaveError(null);
      baseline.current = version;
      if (hashElementsVersion(a.getSceneElementsIncludingDeleted()) === version) setDirty(false);
    } catch (e) {
      setSaveError(message(e));
    }
  }, [setDirty]);

  useEffect(() => {
    if (source === shown.current) return;
    if (dirtyRef.current) setIncomingBoth(source);
    else void load(source);
  }, [source, load]);

  // Leaving with changes not saved yet: save them now.
  useEffect(
    () => () => {
      if (dirtyRef.current) void save();
    },
    [save],
  );

  const onChange = (elements: readonly ExcalidrawElement[]) => {
    const a = api.current;
    if (a && !shownFirst.current) {
      shownFirst.current = true;
      void settleText();
      requestAnimationFrame(() => fit(a));
    }
    const version = hashElementsVersion(elements);
    if (!touched.current) {
      baseline.current = version;
      return;
    }
    if (version === baseline.current) return;
    setDirty(true);
    if (incomingRef.current !== null || !props.current.onSave || props.current.readOnly) return;
    clearTimeout(timer.current);
    timer.current = setTimeout(() => void save(), SAVE_AFTER_MS);
  };

  const touch = () => {
    if (!props.current.readOnly) touched.current = true;
  };

  const onApi = useCallback((a: ExcalidrawImperativeAPI) => {
    api.current = a;
    shownFirst.current = false;
  }, []);

  if (error !== null)
    return (
      <div className="flex h-full min-h-0 flex-col gap-3 overflow-auto p-4">
        <p className="text-sm">
          <span className="font-medium">This diagram can't be shown.</span> <span className="text-muted">{error}</span>
        </p>
        <CodeBlock code={source} lang={format === "mermaid" ? "mermaid" : "json"} />
      </div>
    );

  return (
    <div className="flex h-full min-h-0 flex-col">
      {incoming !== null ? (
        <Bar>
          <span className="min-w-0 flex-1">This file changed elsewhere while you were editing it.</span>
          <Button size="sm" variant="ghost" onClick={() => void load(incoming)}>
            Use the new version
          </Button>
          <Button
            size="sm"
            onClick={() => {
              setIncomingBoth(null);
              shown.current = incoming;
              void save();
            }}
          >
            Keep mine
          </Button>
        </Bar>
      ) : saveError !== null ? (
        <Bar>
          <span className="min-w-0 flex-1 text-err">Not saved: {saveError}</span>
          <Button size="sm" onClick={() => void save()}>
            Try again
          </Button>
        </Bar>
      ) : notes.length ? (
        <Bar>
          <Button size="sm" variant="ghost" aria-expanded={showNotes} onClick={() => setShowNotes(!showNotes)} className="-ml-2 text-muted">
            {notes.length === 1 ? "1 thing in this file was repaired or left out" : `${notes.length} things in this file were repaired or left out`}
          </Button>
          {showNotes ? (
            <ul className="basis-full pb-1 text-xs text-muted">
              {notes.map((n, i) => (
                <li key={i}>{n}</li>
              ))}
            </ul>
          ) : null}
        </Bar>
      ) : null}
      <div
        className="relative min-h-0 flex-1"
        onPointerDownCapture={touch}
        onKeyDownCapture={touch}
        onPasteCapture={touch}
        onDropCapture={touch}
      >
        {initial ? (
          <Excalidraw
            initialData={initial}
            excalidrawAPI={onApi}
            onChange={onChange}
            theme={dark ? THEME.DARK : THEME.LIGHT}
            viewModeEnabled={readOnly}
            aiEnabled={false}
            UIOptions={{
              canvasActions: {
                changeViewBackgroundColor: false,
                clearCanvas: !readOnly,
                export: false,
                loadScene: false,
                saveToActiveFile: false,
                toggleTheme: null,
                saveAsImage: true,
              },
            }}
          >
            <MainMenu>
              <MainMenu.DefaultItems.SaveAsImage />
              <MainMenu.DefaultItems.SearchMenu />
              <MainMenu.DefaultItems.Help />
              {readOnly ? null : <MainMenu.DefaultItems.ClearCanvas />}
            </MainMenu>
          </Excalidraw>
        ) : null}
      </div>
    </div>
  );
}

/**
 * The first view: the whole diagram if its text stays readable, else as much as can be read from its top left. Small ones
 * stay at their size. (Excalidraw's own fitting shrinks without limit.)
 */
function fit(a: ExcalidrawImperativeAPI) {
  const elements = a.getSceneElements();
  if (!elements.length) return;
  const [x1, y1, x2, y2] = getCommonBounds(elements);
  const { width, height } = a.getAppState();
  // Room for Excalidraw's bars above and below.
  const top = width < 730 ? 132 : 80;
  const bottom = width < 730 ? 112 : 64;
  const side = 24;
  const room = { w: width - 2 * side, h: height - top - bottom };
  const zoom = Math.max(MIN_FIT_ZOOM, Math.min(1, room.w / (x2 - x1), room.h / (y2 - y1)));
  const left = (x2 - x1) * zoom <= room.w ? side + (room.w - (x2 - x1) * zoom) / 2 : side;
  const over = (y2 - y1) * zoom <= room.h ? top + (room.h - (y2 - y1) * zoom) / 2 : top;
  a.updateScene({
    appState: { zoom: { value: zoom as NormalizedZoomValue }, scrollX: left / zoom - x1, scrollY: over / zoom - y1 },
    captureUpdate: CaptureUpdateAction.NEVER,
  });
}

function Bar({ children }: { children: ReactNode }) {
  return <div className="flex shrink-0 flex-wrap items-center gap-x-2 border-b border-line px-3 py-1.5 text-sm">{children}</div>;
}
