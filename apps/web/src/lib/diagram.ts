// Diagrams in artifacts: `.excalidraw` files and Mermaid. Agents write Excalidraw's short form (a "skeleton": a box with a
// label, an arrow that names its ends) and get some of it wrong; the whiteboard saves full elements, and a file may hold both.
// This sorts them, repairs what can be repaired, says what it left out, and serializes. Pure, unit-tested; Excalidraw
// itself is only loaded by `features/artifacts/whiteboard/`.

export type DiagramFormat = "excalidraw" | "mermaid";

export function diagramFormat(name: string): DiagramFormat | null {
  const n = name.toLowerCase();
  if (n.endsWith(".excalidraw") || n.endsWith(".excalidraw.json")) return "excalidraw";
  if (n.endsWith(".mmd") || n.endsWith(".mermaid")) return "mermaid";
  return null;
}

type Obj = Record<string, unknown>;
export type Element = Obj & { type: string; id: string };

export interface Board {
  /** Elements as Excalidraw saved them; `restoreElements` fills in whatever is missing. */
  full: Element[];
  /** The short form, repaired, for `convertToExcalidrawElements` with `regenerateIds: false`. Frames come last. */
  skeletons: Element[];
  /** Ends of skeleton arrows that touch a full element: Excalidraw's converter only sees skeletons (`bindArrows`). */
  bindings: Binding[];
  files: Obj;
  /** What was repaired or left out, one sentence each. */
  notes: string[];
}
export interface Binding {
  arrow: string;
  side: "start" | "end";
  to: string;
}
export type Parsed = { ok: true; board: Board } | { ok: false; error: string };

/** Turnout's paper and ink (`index.css`), which Excalidraw inverts for dark mode into almost exactly the dark ones. */
export const PAPER = "#fafbfa";
export const INK = "#151816";
/** Excalidraw's font numbers. Nunito is clean and ships with Excalidraw; the hand-drawn one is the user's choice. */
export const FONT = { hand: 5, sans: 6, code: 3 } as const;
const LABEL_SIZE = 16;
const ARROW_LABEL_SIZE = 14;
const TEXT_SIZE = 16;
const STROKE_WIDTH = 1;
/** A rectangle's corner, close to the 3–4px of the rest of the UI. */
const CORNER = { type: 3, value: 8 };
const GAP = 6;

const SHAPES = new Set(["rectangle", "ellipse", "diamond"]);
const LINEAR = new Set(["arrow", "line"]);
const BINDABLE = new Set([...SHAPES, "text"]);
const KNOWN = new Set([...SHAPES, ...LINEAR, "text", "frame", "magicframe", "freedraw", "image", "embeddable", "iframe"]);
const ALIASES: Record<string, string> = {
  rect: "rectangle",
  box: "rectangle",
  square: "rectangle",
  node: "rectangle",
  circle: "ellipse",
  oval: "ellipse",
  rhombus: "diamond",
  decision: "diamond",
  connector: "arrow",
  edge: "arrow",
  label: "text",
  group: "frame",
};
const FONTS: Record<string, number> = {
  virgil: 1,
  helvetica: 2,
  cascadia: 3,
  code: 3,
  mono: 3,
  monospace: 3,
  excalifont: 5,
  hand: 5,
  handwritten: 5,
  nunito: 6,
  sans: 6,
  "sans-serif": 6,
  normal: 6,
  "lilita one": 7,
  "comic shanns": 8,
  "liberation sans": 9,
};
const NUMBERS = ["x", "y", "width", "height", "angle", "fontSize", "strokeWidth", "roughness", "opacity"];

const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);
const num = (v: unknown): number | undefined => (typeof v === "number" && Number.isFinite(v) ? v : undefined);

// ── JSON ──────────────────────────────────────────────────────────────────────

/** JSON as agents write it: maybe in a code fence, maybe with trailing commas. */
export function parseJson(text: string): { value: unknown } | { error: string } {
  let t = text.replace(/^﻿/, "").trim();
  const fence = /^(`{3,}|~{3,})[^\n]*\n([\s\S]*?)\n\1\s*$/.exec(t);
  if (fence) t = fence[2];
  if (!t) return { error: "The file is empty." };
  try {
    return { value: JSON.parse(t) };
  } catch (e) {
    try {
      return { value: JSON.parse(withoutTrailingCommas(t)) };
    } catch {
      return { error: jsonError(t, e) };
    }
  }
}

function withoutTrailingCommas(t: string): string {
  let out = "";
  let inString = false;
  for (let i = 0; i < t.length; i++) {
    const c = t[i];
    if (inString) {
      out += c;
      if (c === "\\") out += t[++i] ?? "";
      else if (c === '"') inString = false;
      continue;
    }
    if (c === '"') inString = true;
    if (c === ",") {
      const rest = /^\s*([}\]])/.exec(t.slice(i + 1));
      if (rest) continue;
    }
    out += c;
  }
  return out;
}

function jsonError(t: string, e: unknown): string {
  const msg = e instanceof Error ? e.message : String(e);
  if (/line \d+ column \d+/.test(msg)) return `Not valid JSON: ${msg.replace(/ in JSON at position \d+/, "")}`;
  const pos = /position (\d+)/.exec(msg);
  if (!pos) return `Not valid JSON: ${msg}`;
  const before = t.slice(0, Number(pos[1])).split("\n");
  return `Not valid JSON: ${msg.replace(/ in JSON at position \d+.*$/, "")} (line ${before.length} column ${before[before.length - 1].length + 1})`;
}

// ── Elements ──────────────────────────────────────────────────────────────────

export function parseExcalidraw(text: string): Parsed {
  const json = parseJson(text);
  if ("error" in json) return { ok: false, error: json.error };
  const root = json.value;
  const list = Array.isArray(root) ? root : isObj(root) && Array.isArray(root.elements) ? root.elements : null;
  if (!list) return { ok: false, error: 'Expected {"type": "excalidraw", "elements": […]}.' };
  if (isObj(root) && root.type === "excalidrawlib") return { ok: false, error: "This is an Excalidraw library, not a diagram." };
  return { ok: true, board: normalize(list, isObj(root) && isObj(root.files) ? root.files : {}) };
}

/** Elements as they came, full or short, into a `Board`. `route: false` keeps arrows where they are (Mermaid's). */
export function normalize(list: readonly unknown[], files: Obj = {}, { route = true } = {}): Board {
  const notes: string[] = [];
  const ids = new Set<string>();
  const full: Element[] = [];
  const skeletons: Element[] = [];

  list.forEach((raw, i) => {
    const where = `Element ${i + 1}`;
    if (!isObj(raw)) return void notes.push(`${where} is not an object; left out.`);
    if (raw.isDeleted === true) return;
    const given = typeof raw.type === "string" ? raw.type.trim().toLowerCase() : "";
    const type = ALIASES[given] ?? given;
    if (!KNOWN.has(type)) return void notes.push(given ? `${where} has an unknown type "${given}"; left out.` : `${where} has no type; left out.`);
    const el: Obj = { ...raw, type };
    for (const k of NUMBERS) {
      if (typeof el[k] === "string" && el[k] !== "" && Number.isFinite(Number(el[k]))) el[k] = Number(el[k]);
      if (k in el && num(el[k]) === undefined) delete el[k];
    }
    let id = typeof el.id === "string" && el.id.trim() ? el.id.trim() : typeof el.id === "number" ? String(el.id) : "";
    if (!id) id = freshId(`${type}-${i + 1}`, ids);
    else if (ids.has(id)) {
      const again = freshId(id, ids);
      notes.push(`Two elements are called "${id}"; the second is now "${again}".`);
      id = again;
    }
    ids.add(id);
    el.id = id;
    const isFull = num(el.seed) !== undefined && num(el.version) !== undefined && (!LINEAR.has(type) || Array.isArray(el.points));
    (isFull ? full : skeletons).push(el as Element);
  });

  const byId = new Map<string, Element>([...full, ...skeletons].map((e) => [e.id, e]));
  for (const el of full) repairFull(el, byId);
  for (const el of skeletons) shapeSkeleton(el, notes, byId);
  placeLoose(skeletons, full);

  const bindings: Binding[] = [];
  const fullIds = new Set(full.map((e) => e.id));
  const arrows = skeletons.filter((e) => e.type === "arrow" || e.type === "line");
  if (route) routeArrows(arrows, byId);
  for (const a of arrows) {
    for (const side of ["start", "end"] as const) {
      const end = a[side];
      if (!isObj(end) || typeof end.id !== "string") continue;
      // Excalidraw's converter can only bind boxes and text; the arrow still points where it should.
      if (!BINDABLE.has(byId.get(end.id)?.type ?? "")) delete a[side];
      else if (fullIds.has(end.id)) {
        bindings.push({ arrow: a.id, side, to: end.id });
        delete a[side];
      }
    }
    if (a.x === undefined || a.y === undefined) {
      a.x ??= 0;
      a.y ??= 0;
    }
  }

  const frames: Element[] = [];
  const rest: Element[] = [];
  for (const el of skeletons) (el.type === "frame" || el.type === "magicframe" ? frames : rest).push(el);
  const keptFrames = frames.filter((f) => frameChildren(f, [...rest, ...full], byId, notes));

  return { full, skeletons: [...rest, ...keptFrames], bindings, files, notes };
}

function freshId(base: string, taken: Set<string>): string {
  if (!taken.has(base)) return base;
  for (let n = 2; ; n++) if (!taken.has(`${base}-${n}`)) return `${base}-${n}`;
}

/** Things an agent breaks when it edits a saved file by hand. */
function repairFull(el: Element, byId: Map<string, Element>) {
  if (el.type === "text" && typeof el.text === "string") {
    const flat = (s: unknown) => String(s ?? "").replace(/\s+/g, "");
    if (flat(el.originalText) !== flat(el.text)) el.originalText = el.text;
    if (typeof el.containerId === "string" && !byId.has(el.containerId)) el.containerId = null;
  }
  if (typeof el.frameId === "string" && !byId.has(el.frameId)) el.frameId = null;
}

function textOf(v: unknown): string | undefined {
  if (typeof v === "string") return v;
  if (typeof v === "number") return String(v);
  if (isObj(v) && (typeof v.text === "string" || typeof v.text === "number")) return String(v.text);
  return undefined;
}

function fontOf(v: unknown): number | undefined {
  if (typeof v === "number") return v;
  if (typeof v === "string") return FONTS[v.trim().toLowerCase()] ?? FONTS[v.split(",")[0].replace(/["']/g, "").trim().toLowerCase()];
  return undefined;
}

/** Defaults that make it crisp, labels in the right place, sizes from the text. Only what is missing is set. */
function shapeSkeleton(el: Element, notes: string[], byId: Map<string, Element>) {
  el.roughness ??= 0;
  el.strokeWidth ??= STROKE_WIDTH;
  if (el.backgroundColor && !el.fillStyle) el.fillStyle = "solid";

  if (SHAPES.has(el.type) || LINEAR.has(el.type)) {
    const label = textOf(el.label) ?? textOf(el.text);
    delete el.text;
    if (label === undefined || label === "") delete el.label;
    else {
      const given = isObj(el.label) ? el.label : {};
      const size = LINEAR.has(el.type) ? ARROW_LABEL_SIZE : LABEL_SIZE;
      el.label = { ...given, text: label, fontFamily: fontOf(given.fontFamily) ?? fontOf(el.fontFamily) ?? FONT.sans, fontSize: num(given.fontSize) ?? num(el.fontSize) ?? size };
    }
    delete el.fontFamily;
    delete el.fontSize;
  }
  if (el.type === "rectangle" && el.roundness === undefined) el.roundness = CORNER;
  if (el.type === "arrow" && el.endArrowhead === undefined) el.endArrowhead = "triangle";
  if (SHAPES.has(el.type)) {
    const label = isObj(el.label) ? el.label : null;
    const [w, h] = label ? labelBox(String(label.text), num(label.fontSize) ?? LABEL_SIZE, el.type) : [160, 80];
    el.width ??= w;
    el.height ??= h;
  }
  if (el.type === "text") {
    const text = textOf(el.text) ?? textOf(el.label);
    if (text === undefined) {
      notes.push(`Text "${el.id}" has no text; left empty.`);
    }
    el.text = text ?? "";
    delete el.label;
    el.fontFamily = fontOf(el.fontFamily) ?? FONT.sans;
    el.fontSize ??= TEXT_SIZE;
  }
  if (el.type === "frame" || el.type === "magicframe") {
    const name = typeof el.name === "string" ? el.name : (textOf(el.label) ?? textOf(el.text));
    if (name !== undefined) el.name = name;
    delete el.label;
    delete el.text;
  }
  if (LINEAR.has(el.type)) {
    for (const [side, alias] of [
      ["start", "from"],
      ["end", "to"],
    ] as const) {
      const given = el[side] ?? el[alias];
      delete el[alias];
      const raw = typeof given === "string" || typeof given === "number" ? { id: given } : given;
      if (!isObj(raw)) {
        delete el[side];
        continue;
      }
      const end: Obj = typeof raw.id === "number" ? { ...raw, id: String(raw.id) } : raw;
      if (typeof end.id === "string" && !byId.has(end.id)) {
        notes.push(`Arrow "${el.id}" points at "${end.id}", which isn't there.`);
        delete el[side];
        continue;
      }
      if (typeof end.id !== "string" && typeof end.type !== "string") {
        delete el[side];
        continue;
      }
      el[side] = end;
    }
    if (Array.isArray(el.points)) {
      const pts = el.points.filter((p): p is [number, number] => Array.isArray(p) && num(p[0]) !== undefined && num(p[1]) !== undefined);
      if (pts.length >= 2) el.points = pts;
      else delete el.points;
    }
  }
}

/** Width and height of a box that fits its label on a line or two. Nunito is about 0.55em wide per letter. */
export function labelBox(text: string, fontSize: number, type: string): [number, number] {
  const lines = text.split("\n");
  const longest = Math.max(...lines.map((l) => l.length));
  const textW = longest * fontSize * 0.56;
  const wraps = textW > 280 ? Math.ceil(textW / 280) : 1;
  let w = Math.max(140, Math.min(textW, 280) + 48);
  let h = Math.max(64, (lines.length + wraps - 1) * fontSize * 1.25 + 32);
  // Text in an ellipse or diamond only has the middle of it.
  if (type !== "rectangle") [w, h] = [w * 1.35, h * 1.35];
  return [Math.round(w), Math.round(h)];
}

type Box = { x: number; y: number; w: number; h: number; type: string };

function boxOf(el: Element | undefined): Box | null {
  if (!el) return null;
  const x = num(el.x);
  const y = num(el.y);
  if (x === undefined || y === undefined) return null;
  if (LINEAR.has(el.type)) {
    const pts = Array.isArray(el.points) ? (el.points as [number, number][]) : [[0, 0] as [number, number], [num(el.width) ?? 100, num(el.height) ?? 0] as [number, number]];
    const xs = pts.map((p) => x + p[0]);
    const ys = pts.map((p) => y + p[1]);
    return { x: Math.min(...xs), y: Math.min(...ys), w: Math.max(...xs) - Math.min(...xs), h: Math.max(...ys) - Math.min(...ys), type: el.type };
  }
  let w = num(el.width);
  let h = num(el.height);
  if (el.type === "text" && (w === undefined || h === undefined)) {
    const size = num(el.fontSize) ?? TEXT_SIZE;
    const lines = String(el.text ?? "").split("\n");
    w ??= Math.max(...lines.map((l) => l.length)) * size * 0.56;
    h ??= lines.length * size * 1.25;
  }
  if (w === undefined || h === undefined) return null;
  return { x, y, w, h, type: el.type };
}

/** Elements an agent gave no position go in rows below the rest, so nothing lands on top of anything. */
function placeLoose(skeletons: Element[], full: Element[]) {
  const loose = skeletons.filter((e) => !LINEAR.has(e.type) && (e.x === undefined || e.y === undefined) && e.type !== "frame" && e.type !== "magicframe");
  if (!loose.length) return;
  const placed = [...full, ...skeletons].filter((e) => !loose.includes(e)).map(boxOf).filter((b): b is Box => b !== null);
  const left = placed.length ? Math.min(...placed.map((b) => b.x)) : 0;
  let y = placed.length ? Math.max(...placed.map((b) => b.y + b.h)) + 80 : 0;
  let x = left;
  let rowH = 0;
  loose.forEach((el, i) => {
    const b = boxOf({ ...el, x: 0, y: 0 }) ?? { w: 160, h: 80 };
    if (i % 4 === 0 && i > 0) {
      x = left;
      y += rowH + 60;
      rowH = 0;
    }
    el.x ??= x;
    el.y ??= y;
    x += b.w + 60;
    rowH = Math.max(rowH, b.h);
  });
}

const center = (b: Box) => ({ x: b.x + b.w / 2, y: b.y + b.h / 2 });

/** Where a ray from the box's centre in direction (dx, dy) leaves it, `gap` further on. */
function edge(b: Box, dx: number, dy: number, gap: number): { x: number; y: number } {
  const c = center(b);
  const hw = b.w / 2 || 1;
  const hh = b.h / 2 || 1;
  const ax = Math.abs(dx);
  const ay = Math.abs(dy);
  let t: number;
  if (b.type === "ellipse") t = 1 / Math.hypot(dx / hw, dy / hh);
  else if (b.type === "diamond") t = 1 / (ax / hw + ay / hh);
  else t = Math.min(ax ? hw / ax : Infinity, ay ? hh / ay : Infinity);
  const len = Math.hypot(dx, dy) || 1;
  return { x: c.x + dx * t + (dx / len) * gap, y: c.y + dy * t + (dy / len) * gap };
}

/**
 * Straight arrows between the elements they name, whatever x/y the agent wrote: from edge to edge, level or upright where
 * the two overlap, side by side when several connect the same two (a request and its answer).
 */
function routeArrows(arrows: Element[], byId: Map<string, Element>) {
  const pairs = new Map<string, Element[]>();
  for (const a of arrows) {
    if (Array.isArray(a.points) && a.points.length > 2) continue;
    const s = isObj(a.start) && typeof a.start.id === "string" ? a.start.id : null;
    const e = isObj(a.end) && typeof a.end.id === "string" ? a.end.id : null;
    const sb = s ? boxOf(byId.get(s)) : null;
    const eb = e ? boxOf(byId.get(e)) : null;
    if (sb && eb && s !== e) {
      const key = [s, e].sort().join("\u0000");
      pairs.set(key, [...(pairs.get(key) ?? []), a]);
    } else if (sb && (a.x === undefined || a.y === undefined)) {
      const p = edge(sb, 1, 0, GAP);
      setLine(a, p, { x: p.x + 120, y: p.y });
    } else if (eb && (a.x === undefined || a.y === undefined)) {
      const p = edge(eb, -1, 0, GAP);
      setLine(a, { x: p.x - 120, y: p.y }, p);
    }
  }
  for (const group of pairs.values()) {
    group.forEach((a, i) => {
      const sb = boxOf(byId.get((a.start as Obj).id as string))!;
      const eb = boxOf(byId.get((a.end as Obj).id as string))!;
      const shift = (i - (group.length - 1) / 2) * 18;
      setLine(a, ...between(sb, eb, shift));
    });
  }
}

function between(sb: Box, eb: Box, shift: number): [{ x: number; y: number }, { x: number; y: number }] {
  const top = Math.max(sb.y, eb.y);
  const bottom = Math.min(sb.y + sb.h, eb.y + eb.h);
  const leftmost = Math.max(sb.x, eb.x);
  const rightmost = Math.min(sb.x + sb.w, eb.x + eb.w);
  const rectish = sb.type === "rectangle" && eb.type === "rectangle";
  const clamp = (v: number, lo: number, hi: number) => Math.min(Math.max(v, lo + 8), hi - 8);
  // Side by side and overlapping vertically: a level arrow through the middle of the overlap.
  if (rectish && bottom - top > 24 && (sb.x + sb.w <= eb.x || eb.x + eb.w <= sb.x)) {
    const y = clamp((top + bottom) / 2 + shift, top, bottom);
    const right = sb.x < eb.x;
    return [
      { x: right ? sb.x + sb.w + GAP : sb.x - GAP, y },
      { x: right ? eb.x - GAP : eb.x + eb.w + GAP, y },
    ];
  }
  if (rectish && rightmost - leftmost > 24 && (sb.y + sb.h <= eb.y || eb.y + eb.h <= sb.y)) {
    const x = clamp((leftmost + rightmost) / 2 + shift, leftmost, rightmost);
    const down = sb.y < eb.y;
    return [
      { x, y: down ? sb.y + sb.h + GAP : sb.y - GAP },
      { x, y: down ? eb.y - GAP : eb.y + eb.h + GAP },
    ];
  }
  const a = center(sb);
  const b = center(eb);
  const dx = b.x - a.x;
  const dy = b.y - a.y;
  const len = Math.hypot(dx, dy) || 1;
  const off = { x: (-dy / len) * shift, y: (dx / len) * shift };
  const p = edge(sb, dx, dy, GAP);
  const q = edge(eb, -dx, -dy, GAP);
  return [
    { x: p.x + off.x, y: p.y + off.y },
    { x: q.x + off.x, y: q.y + off.y },
  ];
}

function setLine(a: Element, p: { x: number; y: number }, q: { x: number; y: number }) {
  const r = (v: number) => Math.round(v * 10) / 10;
  a.x = r(p.x);
  a.y = r(p.y);
  a.points = [
    [0, 0],
    [r(q.x - p.x), r(q.y - p.y)],
  ];
  a.width = Math.abs(r(q.x - p.x));
  a.height = Math.abs(r(q.y - p.y));
}

/** A frame's children: the ids it names that exist, or else what lies inside it. False: nothing to draw, left out. */
function frameChildren(frame: Element, others: Element[], byId: Map<string, Element>, notes: string[]): boolean {
  let kids: Element[];
  if (Array.isArray(frame.children)) {
    kids = frame.children.map((id) => byId.get(String(id))).filter((e): e is Element => !!e && e.type !== "frame" && e.type !== "magicframe");
  } else {
    const fb = boxOf(frame);
    kids = fb ? others.filter((e) => e.type !== "frame" && !e.containerId && inside(boxOf(e), fb)) : [];
  }
  const given = boxOf(frame);
  if (!given) {
    const boxes = kids.map(boxOf).filter((b): b is Box => b !== null);
    if (!boxes.length) {
      notes.push(`Frame "${frame.name ?? frame.id}" has no size and nothing in it; left out.`);
      return false;
    }
    const pad = 32;
    const x = Math.min(...boxes.map((b) => b.x)) - pad;
    const y = Math.min(...boxes.map((b) => b.y)) - pad;
    frame.width = Math.max(...boxes.map((b) => b.x + b.w)) + pad - x;
    frame.height = Math.max(...boxes.map((b) => b.y + b.h)) + pad - y;
    frame.x = x;
    frame.y = y;
  }
  // Full children get their frame here; the converter only knows skeletons.
  const full = kids.filter((k) => num(k.seed) !== undefined);
  for (const k of full) {
    k.frameId = frame.id;
    for (const e of byId.values()) if (e.containerId === k.id) e.frameId = frame.id;
  }
  frame.children = kids.filter((k) => !full.includes(k)).map((k) => k.id);
  return true;
}

function inside(b: Box | null, f: Box): boolean {
  return !!b && b.x >= f.x && b.y >= f.y && b.x + b.w <= f.x + f.w && b.y + b.h <= f.y + f.h;
}

/**
 * Excalidraw's converter puts every arrow that touches something in a frame into that frame, where it is cut off at the
 * edge. An arrow belongs to a frame only if it lies inside it.
 */
export function freeCrossingArrows<T extends Obj & { id: string }>(elements: readonly T[]): T[] {
  const byId = new Map(elements.map((e) => [e.id, e as Obj]));
  const freed = new Set<string>();
  for (const e of elements) {
    if (!LINEAR.has(String(e.type)) || typeof e.frameId !== "string") continue;
    const frame = boxOf(byId.get(e.frameId) as Element | undefined);
    if (!frame || !inside(boxOf(e as unknown as Element), frame)) freed.add(e.id);
  }
  if (!freed.size) return [...elements];
  return elements.map((e) => (freed.has(e.id) || (typeof e.containerId === "string" && freed.has(e.containerId)) ? { ...e, frameId: null } : e));
}

/** Binds skeleton arrows to the full elements they named (see `Board.bindings`). */
export function bindArrows<T extends Obj & { id: string }>(elements: readonly T[], bindings: readonly Binding[]): T[] {
  if (!bindings.length) return [...elements];
  const out = elements.map((e) => ({ ...e }));
  const byId = new Map(out.map((e) => [e.id, e as Obj]));
  for (const { arrow, side, to } of bindings) {
    const a = byId.get(arrow);
    const t = byId.get(to);
    if (!a || !t) continue;
    a[`${side}Binding`] = { elementId: to, focus: 0, gap: GAP };
    const bound = Array.isArray(t.boundElements) ? (t.boundElements as Obj[]) : [];
    if (!bound.some((b) => b.id === arrow)) t.boundElements = [...bound, { type: "arrow", id: arrow }];
  }
  return out;
}

/** Colours Mermaid writes into its drawings whatever the theme, and ours for them (light; Excalidraw inverts for dark). */
const MERMAID_COLOURS: Record<string, string> = {
  "#eaeaea": "transparent",
  "#666": INK,
  "#666666": INK,
  "#999": "#8f9490",
  "#999999": "#8f9490",
  "#adb5bd": "#8f9490",
  "#e9ecef": "#f0f3f1",
  "#edf2ae": "#ebefec",
  "#fff5ad": "#ebefec",
  "#1f1f1f": INK,
  "#000000": INK,
  "#333": INK,
  "#333333": INK,
};

/** Mermaid's converter output in Turnout's look: crisp, our font, our greys instead of Mermaid's yellow notes. */
export function fromMermaid(elements: readonly unknown[], files: Obj = {}): Board {
  const recolour = (v: unknown) => (typeof v === "string" ? (MERMAID_COLOURS[v.toLowerCase()] ?? v) : v);
  const board = normalize(
    elements.map((e) => (isObj(e) ? { ...e, strokeColor: recolour(e.strokeColor), backgroundColor: recolour(e.backgroundColor) } : e)),
    files,
    { route: false },
  );
  for (const el of board.skeletons) {
    if (el.strokeColor === undefined) delete el.strokeColor;
    if (el.backgroundColor === undefined) delete el.backgroundColor;
  }
  return board;
}

// ── Saving ────────────────────────────────────────────────────────────────────

/** The whole board as a `.excalidraw` file: live elements and only the images they show. */
export function serializeBoard(elements: readonly Obj[], files: Obj = {}): string {
  const live = elements.filter((e) => !e.isDeleted);
  const used = new Set(live.filter((e) => e.type === "image").map((e) => e.fileId));
  const kept = Object.fromEntries(Object.entries(files).filter(([id]) => used.has(id)));
  return `${JSON.stringify({ type: "excalidraw", version: 2, source: "turnout", elements: live, appState: { viewBackgroundColor: PAPER }, files: kept }, null, 2)}\n`;
}
