import { describe, expect, it } from "vitest";
import { bindArrows, diagramFormat, freeCrossingArrows, fromMermaid, normalize, parseExcalidraw, parseJson, serializeBoard, type Board } from "./diagram";

const board = (text: string): Board => {
  const r = parseExcalidraw(text);
  if (!r.ok) throw new Error(r.error);
  return r.board;
};
const file = (elements: unknown[]) => JSON.stringify({ type: "excalidraw", version: 2, elements });
const byId = (b: Board, id: string) => [...b.full, ...b.skeletons].find((e) => e.id === id)!;
const FULL = { seed: 1, version: 3, versionNonce: 2, groupIds: [], isDeleted: false };

describe("format", () => {
  it("goes by the name", () => {
    expect(diagramFormat("docs/arch.excalidraw")).toBe("excalidraw");
    expect(diagramFormat("A.Excalidraw.json")).toBe("excalidraw");
    expect(diagramFormat("flow.mmd")).toBe("mermaid");
    expect(diagramFormat("flow.mermaid")).toBe("mermaid");
    expect(diagramFormat("notes.md")).toBeNull();
  });
});

describe("JSON", () => {
  it("forgives fences and trailing commas, not commas in strings", () => {
    expect(parseJson('```json\n{"a": [1, 2,],}\n```')).toEqual({ value: { a: [1, 2] } });
    expect(parseJson('{"a": ",]", "b": 1,}')).toEqual({ value: { a: ",]", b: 1 } });
  });

  it("says where it breaks", () => {
    const r = parseJson('{\n  "a": 1\n  "b": 2\n}');
    expect("error" in r && r.error).toMatch(/^Not valid JSON: .*line 3/);
    expect(parseJson("   ")).toEqual({ error: "The file is empty." });
  });

  it("refuses what isn't a diagram", () => {
    expect(parseExcalidraw('{"type": "excalidraw"}')).toEqual({ ok: false, error: expect.stringContaining('"elements"') });
    expect(parseExcalidraw('{"type": "excalidrawlib", "elements": []}').ok).toBe(false);
  });
});

describe("the short form agents write", () => {
  const arch = file([
    { type: "rectangle", id: "hub", x: 0, y: 0, width: 180, height: 70, label: { text: "Hub" } },
    { type: "rectangle", id: "node", x: 400, y: 10, width: 180, height: 70, label: { text: "Node" } },
    { type: "arrow", x: 180, y: 35, start: { id: "hub" }, end: { id: "node" }, label: { text: "iroh" } },
    { type: "text", x: 0, y: 120, text: "Notes" },
  ]);

  it("keeps ids, makes the missing ones, and sets a crisp look", () => {
    const b = board(arch);
    expect(b.full).toEqual([]);
    expect(b.skeletons.map((e) => e.id)).toEqual(["hub", "node", "arrow-3", "text-4"]);
    const hub = byId(b, "hub");
    expect(hub).toMatchObject({ roughness: 0, strokeWidth: 1, label: { text: "Hub", fontFamily: 6, fontSize: 16 } });
    expect(byId(b, "text-4")).toMatchObject({ text: "Notes", fontFamily: 6, fontSize: 16 });
    expect(b.notes).toEqual([]);
  });

  it("draws arrows from edge to edge, level where the boxes overlap", () => {
    const a = byId(board(arch), "arrow-3");
    // Overlap of 0..70 and 10..80 is 10..70: the middle is 40.
    expect(a).toMatchObject({ x: 186, y: 40, points: [[0, 0], [208, 0]], width: 208, height: 0 });
    expect(a.start).toEqual({ id: "hub" });
    expect(a.label).toMatchObject({ text: "iroh", fontSize: 14 });
  });

  it("works out arrows without any coordinates, also between ellipses and diamonds", () => {
    const b = board(
      file([
        { type: "ellipse", id: "a", x: 0, y: 0, width: 100, height: 100 },
        { type: "diamond", id: "b", x: 300, y: 300, width: 100, height: 100 },
        { type: "arrow", from: "a", to: "b" },
      ]),
    );
    const a = byId(b, "arrow-3");
    const [x, y] = [a.x as number, a.y as number];
    // On the circle (r = 50 around 50,50) plus the gap, towards the diamond.
    expect(Math.hypot(x - 50, y - 50)).toBeCloseTo(56, 0);
    const [, [dx, dy]] = a.points as number[][];
    // The diamond's edge at 45° is at |dx|+|dy| = 50 from its centre (350, 350).
    expect(Math.abs(350 - (x + dx)) + Math.abs(350 - (y + dy))).toBeCloseTo(50 + 6 * Math.SQRT2, 0);
  });

  it("puts a request and its answer side by side", () => {
    const b = board(
      file([
        { type: "rectangle", id: "c", x: 0, y: 0, width: 100, height: 200 },
        { type: "rectangle", id: "s", x: 300, y: 0, width: 100, height: 200 },
        { type: "arrow", id: "req", start: "c", end: "s", label: "GET" },
        { type: "arrow", id: "res", start: "s", end: "c", label: "200" },
      ]),
    );
    const req = byId(b, "req");
    const res = byId(b, "res");
    expect(req.y).toBe(91);
    expect(res.y).toBe(109);
    expect(req.x).toBe(106);
    expect(res.x).toBe(294);
    expect((res.points as number[][])[1][0]).toBe(-188);
  });

  it("sizes boxes from their label and places those without a position below the rest", () => {
    const b = board(
      file([
        { type: "rectangle", id: "a", x: 0, y: 0, width: 100, height: 50 },
        { type: "rect", id: "b", text: "A rather long name for a service" },
        { type: "box", id: "c", label: "C" },
      ]),
    );
    const bb = byId(b, "b");
    const c = byId(b, "c");
    expect(bb).toMatchObject({ type: "rectangle", x: 0, y: 130, label: { text: "A rather long name for a service" } });
    expect(bb.width).toBeGreaterThan(200);
    expect(bb.text).toBeUndefined();
    expect(c).toMatchObject({ y: 130, width: 140, height: 64 });
    expect(c.x).toBe((bb.width as number) + 60);
  });

  it("fills frames with what lies inside them, or sizes them around what they name", () => {
    const b = board(
      file([
        { type: "frame", id: "f", x: -20, y: -20, width: 300, height: 200, name: "Hub" },
        { type: "rectangle", id: "in", x: 0, y: 0, width: 100, height: 50 },
        { type: "rectangle", id: "out", x: 400, y: 0, width: 100, height: 50 },
        { type: "frame", id: "g", children: ["out", "ghost"], label: "Nodes" },
      ]),
    );
    expect(b.skeletons.map((e) => e.id)).toEqual(["in", "out", "f", "g"]);
    expect(byId(b, "f").children).toEqual(["in"]);
    expect(byId(b, "g")).toMatchObject({ name: "Nodes", children: ["out"], x: 368, y: -32, width: 164, height: 114 });
  });

  it("says what it left out", () => {
    const b = board(
      file([
        { type: "rectangle", id: "a", x: 0, y: 0 },
        { type: "cloud", id: "x" },
        "nonsense",
        { id: "no-type" },
        { type: "arrow", x: 0, y: 0, start: { id: "a" }, end: { id: "missing" } },
        { type: "rectangle", id: "a", x: 300, y: 0 },
        { type: "frame", id: "empty" },
        { type: "rectangle", id: "gone", isDeleted: true },
      ]),
    );
    expect(b.notes).toEqual([
      'Element 2 has an unknown type "cloud"; left out.',
      "Element 3 is not an object; left out.",
      "Element 4 has no type; left out.",
      'Two elements are called "a"; the second is now "a-2".',
      'Arrow "arrow-5" points at "missing", which isn\'t there.',
      'Frame "empty" has no size and nothing in it; left out.',
    ]);
    expect(b.skeletons.map((e) => e.id)).toEqual(["a", "arrow-5", "a-2"]);
    expect(byId(b, "arrow-5").end).toBeUndefined();
  });

  it("reads numbers written as strings and font names", () => {
    const b = board(file([{ type: "text", id: "t", x: "10", y: "oops", text: "x", fontFamily: "Cascadia, monospace" }]));
    expect(byId(b, "t")).toMatchObject({ x: 10, y: 0, fontFamily: 3 });
  });

  it("drops bindings the converter can't make but keeps the arrow where it points", () => {
    const b = board(
      file([
        { type: "frame", id: "f", x: 0, y: 0, width: 100, height: 100 },
        { type: "rectangle", id: "r", x: 300, y: 0, width: 100, height: 100 },
        { type: "arrow", id: "a", start: "f", end: "r" },
      ]),
    );
    const a = byId(b, "a");
    expect(a.start).toBeUndefined();
    expect(a.end).toEqual({ id: "r" });
    expect(a.x).toBe(106);
  });
});

describe("saved files and a mix of both", () => {
  const saved = { ...FULL, type: "rectangle", id: "hub", x: 0, y: 0, width: 100, height: 100, boundElements: [{ type: "text", id: "lbl" }] };
  const label = { ...FULL, type: "text", id: "lbl", x: 10, y: 40, width: 80, height: 20, text: "Hub v2", originalText: "Hub", containerId: "hub", frameId: "nope" };

  it("keeps full elements as they are, repairing what an agent's hand-edit broke", () => {
    const b = board(file([saved, label]));
    expect(b.skeletons).toEqual([]);
    expect(byId(b, "hub")).toEqual(saved);
    expect(byId(b, "lbl")).toMatchObject({ originalText: "Hub v2", containerId: "hub", frameId: null });
  });

  it("binds new short arrows to saved boxes after converting", () => {
    const b = board(
      file([saved, label, { type: "rectangle", id: "node", x: 300, y: 0, width: 100, height: 100, label: "Node" }, { type: "arrow", id: "a", start: "hub", end: "node" }]),
    );
    expect(b.bindings).toEqual([{ arrow: "a", side: "start", to: "hub" }]);
    const a = byId(b, "a");
    expect(a.start).toBeUndefined();
    expect(a.end).toEqual({ id: "node" });
    expect(a.x).toBe(106);

    const bound = bindArrows<Record<string, unknown> & { id: string }>([{ ...saved }, { id: "a", type: "arrow" }], b.bindings);
    expect(bound[0].boundElements).toEqual([
      { type: "text", id: "lbl" },
      { type: "arrow", id: "a" },
    ]);
    expect(bound[1]).toMatchObject({ startBinding: { elementId: "hub", focus: 0, gap: 6 } });
  });

  it("puts saved elements into a short frame", () => {
    const b = board(file([saved, label, { type: "frame", id: "f", x: -50, y: -50, width: 300, height: 300 }]));
    expect(byId(b, "hub").frameId).toBe("f");
    expect(byId(b, "lbl").frameId).toBe("f");
    expect(byId(b, "f").children).toEqual([]);
  });

  it("leaves Mermaid's arrows where Mermaid put them", () => {
    const b = normalize(
      [
        { type: "rectangle", id: "A", x: 0, y: 0, width: 100, height: 50 },
        { type: "rectangle", id: "B", x: 0, y: 200, width: 100, height: 50 },
        { type: "arrow", id: "e", x: 50, y: 50, points: [[0, 0], [10, 80], [0, 150]], start: { id: "A" }, end: { id: "B" } },
        { type: "arrow", id: "f", x: 1, y: 2, start: { id: "A" }, end: { id: "B" } },
      ],
      {},
      { route: false },
    );
    expect(b.skeletons.find((e) => e.id === "f")).toMatchObject({ x: 1, y: 2 });
    expect(b.skeletons.find((e) => e.id === "e")!.points).toHaveLength(3);
  });
});

describe("Mermaid", () => {
  it("leaves its arrows where Mermaid put them and paints its yellow notes grey", () => {
    const b = fromMermaid([
      { type: "rectangle", id: "A", x: 0, y: 0, width: 100, height: 50, strokeColor: "#666", backgroundColor: "#eaeaea" },
      { type: "rectangle", id: "N", x: 0, y: 100, width: 100, height: 50, backgroundColor: "#EDF2AE", label: { text: "note" } },
      { type: "arrow", id: "e", x: 1, y: 2, start: { id: "A" }, end: { id: "N" }, strokeColor: "#123456" },
    ]);
    const [a, n, e] = b.skeletons;
    expect(a).toMatchObject({ strokeColor: "#151816", backgroundColor: "transparent", roughness: 0 });
    expect(n).toMatchObject({ backgroundColor: "#ebefec", fillStyle: "solid", label: { fontFamily: 6 } });
    expect("strokeColor" in n).toBe(false);
    expect(e).toMatchObject({ x: 1, y: 2, strokeColor: "#123456" });
  });
});

describe("after converting", () => {
  it("takes arrows that leave a frame out of it, with their label", () => {
    const out = freeCrossingArrows([
      { id: "f", type: "frame", x: 0, y: 0, width: 100, height: 100 },
      { id: "in", type: "arrow", x: 10, y: 10, points: [[0, 0], [50, 0]], frameId: "f" },
      { id: "out", type: "arrow", x: 50, y: 10, points: [[0, 0], [200, 0]], frameId: "f" },
      { id: "lbl", type: "text", x: 100, y: 0, width: 20, height: 10, containerId: "out", frameId: "f" },
      { id: "box", type: "rectangle", x: 10, y: 10, width: 20, height: 20, frameId: "f" },
    ]);
    expect(out.map((e) => e.frameId ?? null)).toEqual([null, "f", null, null, "f"]);
  });
});

describe("saving", () => {
  it("writes live elements and only the images in use", () => {
    const text = serializeBoard(
      [
        { id: "a", type: "image", fileId: "f1" },
        { id: "b", type: "rectangle", isDeleted: true },
      ],
      { f1: { id: "f1", dataURL: "data:" }, f2: { id: "f2", dataURL: "data:" } },
    );
    const json = JSON.parse(text);
    expect(json).toMatchObject({ type: "excalidraw", version: 2, source: "turnout", appState: { viewBackgroundColor: "#fafbfa" } });
    expect(json.elements.map((e: { id: string }) => e.id)).toEqual(["a"]);
    expect(Object.keys(json.files)).toEqual(["f1"]);
    expect(board(text).full).toEqual([]);
  });
});
