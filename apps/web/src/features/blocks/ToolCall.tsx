// Tool calls on the chat's track: one quiet line each ("Read src/a.rs", "Ran `cargo test`", "Edited a.ts +12 −3"),
// closed until pressed, also while they run or are being written. A run of finished calls folds into one line ("Read 5
// files, ran 2 commands"). A failure that ended the turn stays in view; what runs now has ink passing along its line. Opened: real diffs, the file that was read, what a command
// printed, each coloured and cut short with a way to see all.
import { memo, useEffect, useMemo, useState, type ReactNode } from "react";
import { cx, Spinner } from "../../components/ui";
import { EndMark } from "../../components/status";
import { IconChevron, IconInfo, IconXCircle } from "../../components/icons";
import { toolOutput, type ItemOf } from "../../lib/timeline";
import { elapsed } from "../../lib/format";
import { ansi, commandOutput, describeTool, editRows, groupStats, readContent, shortPath, summarize, type AnsiSpan } from "../../lib/tools";
import { highlight, paint, TOKEN } from "../code/highlight";
import type { DiffRow } from "../code/parsePatch";
import "../code/code.css";

/** Inline icon slot for activity rows (kept exported for AgentMessage, Plan, Subagent). */
export function Tick({ children }: { children: ReactNode }) {
  return (
    <span aria-hidden className="inline-flex size-3.5 shrink-0 items-center justify-center">
      {children}
    </span>
  );
}
export const DASH = <span className="size-1 rounded-full bg-ghost" />;

/** Quiet activity row: soft pill hover ground, zero rail clutter. */
export const LINE =
  "group/tool -mx-2 flex min-h-7 w-[calc(100%+1rem)] min-w-0 items-center gap-2 rounded-lg px-2 py-0.5 text-left text-[12.5px] text-muted hover:bg-fg/[0.04] hover:text-fg focus-visible:outline-offset-0 pointer-coarse:min-h-11";
export const CHEVRON = "shrink-0 text-ghost transition-transform duration-150 group-hover/tool:text-muted";

/** Only set tool targets in mono when they are genuinely code: commands, file paths, or technical search patterns. */
function isCodeTarget(line: ReturnType<typeof describeTool>): boolean {
  if (!line.target) return false;
  if (line.sort === "execute") return true;
  if (line.sort === "read" || line.sort === "edit" || line.sort === "delete" || line.sort === "move") {
    return !/^\d+\s+files?$/.test(line.target);
  }
  if (line.sort === "search") {
    return /[/\\.*[\]()^$|:]/.test(line.target) || !/\s/.test(line.target);
  }
  return false;
}

export function ToolCall({
  it,
  running,
  wentOn = true,
  ending = false,
  since,
}: {
  it: ItemOf<"tool">;
  running: boolean;
  /** More work followed in its turn: a failure it caused was not the end of it. */
  wentOn?: boolean;
  /** The last thing in the chat, and it runs: the end of the track, and how long the turn has taken. */
  ending?: boolean;
  since?: number;
}) {
  const p = it.payload;
  // Turnout's own entries (setup, why an agent stopped): `SessionEmitter::note` in the daemon.
  const note = p.raw as { turnout?: string; output?: string } | null;
  const own = typeof note?.turnout === "string";
  const failed = p.status === "failed";
  const unfinished = p.status === "pending" || p.status === "in_progress";
  // A command the agent sent to the background runs on after its turn, as long as its node follows it (the Hub keeps
  // its live output, empty until it prints).
  const background = p.status === "background";
  const followed = background && it.live?.output !== undefined;
  // Some agents never move a call past `pending`, so whether it runs depends on the chat.
  const active = (unfinished && running) || followed;
  const [toggled, setOpen] = useState<boolean | null>(null);
  // A failure that ended the turn is open. While the agent works it is closed like everything else (it would open and
  // close again as soon as the agent went on): a red line with its exit code, a press away.
  const open = toggled ?? (failed && !wentOn && !running);
  const line = useMemo(() => describeTool(it, active), [it, active]);
  const ended = typeof (p.raw as { backgroundEnded?: unknown } | null)?.backgroundEnded === "string";
  const state = failed
    ? "Failed"
    : unfinished && !running
      ? "No result"
      : followed
        ? "In background"
        : background
          ? "Not followed"
          : ended
            ? "Session ended"
            : null;
  const exit = line.exit !== undefined && line.exit !== 0 ? line.exit : undefined;
  // No title yet: the agent is still writing what it wants to do.
  const nothing = !line.target && !line.verb;
  const label = own ? (
    <span className="min-w-0 truncate">{p.title}</span>
  ) : nothing ? (
    <span className={cx("min-w-0 truncate", active && "shimmer")}>{active ? "Preparing" : "Stopped before it began"}</span>
  ) : (
    <span className={cx("min-w-0 truncate", active && "shimmer")}>
      {line.verb ? (
        <>
          <span className={active ? undefined : "text-muted group-hover/tool:text-fg"}>{line.verb}</span>{" "}
        </>
      ) : null}
      {/* The target on its own, so it can be found and selected as is. */}
      <span className={cx(isCodeTarget(line) && "font-code text-xs", !active && (failed ? "text-fg" : "text-fg/85"))}>{line.target}</span>
    </span>
  );

  // Turnout's own notes ("The agent stopped", branch/merge/env notices) live inside one unified,
  // soft rounded card rather than a floating header row with a separate detached box below it.
  if (own) {
    return (
      <div className="my-1 overflow-hidden rounded-[14px] border border-line bg-pane/75 shadow-card">
        {ending ? <span aria-hidden className="track-end" /> : null}
        <button
          type="button"
          onClick={() => setOpen(!open)}
          aria-expanded={open}
          title={p.title || undefined}
          className="group/tool flex min-h-8 w-full min-w-0 items-center gap-2 px-3.5 py-1.5 text-left text-[12.5px] text-muted hover:bg-fg/[0.025] hover:text-fg pointer-coarse:min-h-11"
        >
          <span aria-hidden className={cx("inline-flex shrink-0 items-center", failed ? "text-err" : active ? "text-fg" : "text-faint")}>
            {failed ? <IconXCircle size={13} /> : active ? <Spinner size={11} /> : <IconInfo size={13} />}
          </span>
          <span className={cx("min-w-0 truncate font-medium", failed ? "text-fg/90" : "text-muted group-hover/tool:text-fg")}>{p.title}</span>
          <IconChevron size={11} className={cx(CHEVRON, open && "rotate-90")} />
          {state ? (
            <span className={cx("ml-auto shrink-0 pl-2 text-xs", failed ? "text-err" : "text-faint")} title={ended ? String((p.raw as { backgroundEnded: string }).backgroundEnded) : undefined}>
              {state}
            </span>
          ) : (
            <span className="sr-only">{active ? "Running" : "Done"}</span>
          )}
        </button>
        {open ? <ToolBody it={it} line={line} own active={active} inCard /> : null}
      </div>
    );
  }

  return (
    <>
      {ending ? <span aria-hidden className="track-end" /> : null}
      <button type="button" onClick={() => setOpen(!open)} aria-expanded={open} title={p.title || undefined} className={LINE}>
        <Tick>
          {failed ? (
            <span className="text-err">
              <EndMark kind="cross" />
            </span>
          ) : active ? (
            <Spinner size={11} className="text-fg" />
          ) : (
            DASH
          )}
        </Tick>
        {label}
        {line.detail ? <span className="shrink-0 text-xs text-faint">{line.detail}</span> : null}
        {line.added || line.deleted ? (
          <span className="shrink-0 font-code text-xs tabular-nums">
            {line.added ? <span className="text-ok">+{line.added}</span> : null}
            {line.added && line.deleted ? " " : null}
            {line.deleted ? <span className="text-err">−{line.deleted}</span> : null}
          </span>
        ) : null}
        {exit !== undefined ? <span className="shrink-0 text-xs text-err">exit {exit}</span> : null}
        <IconChevron size={11} className={cx(CHEVRON, open && "rotate-90")} />
        {state ? (
          <span className={cx("ml-auto shrink-0 pl-2 text-xs", failed ? "text-err" : "text-faint")} title={ended ? String((p.raw as { backgroundEnded: string }).backgroundEnded) : undefined}>
            {state}
          </span>
        ) : ending && since ? (
          // Hidden from the live region, which would read every second aloud.
          <span aria-hidden className="ml-auto shrink-0 pl-2 text-xs text-faint tabular-nums">
            <Elapsed since={since} />
          </span>
        ) : (
          <span className="sr-only">{active ? "Running" : "Done"}</span>
        )}
      </button>
      {open ? <ToolBody it={it} line={line} own={false} active={active} /> : null}
    </>
  );
}

/** How long this has gone on, to the second. */
export function Elapsed({ since }: { since: number }) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(t);
  }, []);
  return <>{elapsed(now - since)}</>;
}

/** A run of finished calls, as one line until opened; then each is a line of its own. */
export const ToolGroup = memo(
  function ToolGroup({ items }: { items: ItemOf<"tool">[] }) {
    const [open, setOpen] = useState(false);
    const summary = useMemo(() => summarize(items), [items]);
    const stats = useMemo(() => groupStats(items), [items]);
    return (
      <>
        <button type="button" onClick={() => setOpen(!open)} aria-expanded={open} className={LINE}>
          <Tick>{DASH}</Tick>
          <span className="min-w-0 truncate">{summary}</span>
          {stats.added || stats.deleted ? (
            <span className="shrink-0 font-code text-xs tabular-nums">
              {stats.added ? <span className="text-ok">+{stats.added}</span> : null}
              {stats.added && stats.deleted ? " " : null}
              {stats.deleted ? <span className="text-err">−{stats.deleted}</span> : null}
            </span>
          ) : null}
          <IconChevron size={11} className={cx(CHEVRON, open && "rotate-90")} />
        </button>
        {open ? (
          <div className="mt-0.5 mb-1.5 ml-1.5 border-l border-line pl-3">
            {items.map((it) => (
              <div key={it.id}>
                <ToolCall it={it} running={false} />
              </div>
            ))}
          </div>
        ) : null}
      </>
    );
  },
  (a, b) => a.items.length === b.items.length && a.items.every((it, i) => it === b.items[i]),
);

// --- opened ------------------------------------------------------------------------------

const BOX = "mt-1 mb-2 overflow-hidden rounded-xl border border-line bg-pane";
const NOTE_BOX = "mt-1 mb-2 overflow-hidden rounded-xl border border-line-soft bg-pane/75";

/** Whether generic tool output looks like structured code, JSON, ANSI terminal output, or path listings rather than prose. */
function looksCodeOutput(text: string): boolean {
  const s = text.trim();
  if (!s) return false;
  if (s.includes("\x1b[")) return true;
  if ((s.startsWith("{") && s.endsWith("}")) || (s.startsWith("[") && s.endsWith("]"))) {
    try {
      JSON.parse(s);
      return true;
    } catch {
      // Not valid JSON; keep checking.
    }
  }
  const lines = s.split("\n");
  if (lines.length >= 2) {
    // Grep / path:line / unified diff / stack trace style lines.
    const structured = lines.filter((l) => /^[\w./~-]+:\d+[:\s]|^[+-]{3}\s|^@@\s|^\s+at\s|^\s*\d+\s*[|│\t]/.test(l)).length;
    if (structured >= Math.min(2, lines.length)) return true;
  }
  return false;
}

function ToolBody({ it, line, own, active, inCard = false }: { it: ItemOf<"tool">; line: ReturnType<typeof describeTool>; own: boolean; active: boolean; inCard?: boolean }) {
  const raw = it.payload.raw;
  if (own) {
    const note = raw as { turnout?: string; output?: string };
    const out = note.output || "";
    // Only `setup` holds raw shell command output; every other Turnout note (stopped, branch, merge, …) is human prose.
    if (note.turnout === "setup") return <Output text={out} empty="Nothing more to say" bare={inCard} divided={inCard} />;
    return <NoteOutput text={out} empty="Nothing more to say" bare={inCard} />;
  }
  if (line.edits.length) {
    const paths = [...new Set(line.edits.map((e) => e.path))];
    return (
      <div className="mt-0.5 mb-2 flex flex-col gap-2">
        {line.edits.map((e, i) => (
          <div key={i} className={cx(BOX, "my-0!")}>
            {paths.length > 1 && (i === 0 || line.edits[i - 1].path !== e.path) ? (
              <div className="truncate border-b border-line px-3 py-1 font-mono text-xs text-muted">{shortPath(e.path, "", paths)}</div>
            ) : null}
            <CodeRows path={e.path} rows={editRows(e)} limit={80} />
          </div>
        ))}
      </div>
    );
  }
  if (line.sort === "read") {
    const read = readContent(raw);
    if (read)
      return (
        <div className={BOX}>
          <CodeRows path={line.target} rows={read.rows} limit={40} />
          {read.more ? <p className="border-t border-line px-3 py-1 text-xs text-faint">{read.more}</p> : null}
        </div>
      );
  }
  if (line.sort === "execute") {
    const command = it.payload.title || it.live?.input || "";
    const output = active ? it.live?.output : commandOutput(raw);
    // The line cuts long commands off; here they are whole.
    const whole = command.length > 70 || command.includes("\n");
    return (
      <div className={BOX}>
        {whole ? <Command text={command} /> : null}
        <Output text={output ?? ""} empty={active ? "Still running" : "No output"} bare tail exit={line.exit} divided={whole} />
      </div>
    );
  }
  const text = toolOutput(raw);
  if (text) {
    return line.sort === "think" || !looksCodeOutput(text) ? <NoteOutput text={text} /> : <Output text={text} />;
  }
  // Nothing readable: what the agent sent, as it sent it.
  const input = (raw as { rawInput?: unknown } | null)?.rawInput;
  const json = input === undefined ? "" : JSON.stringify(input, null, 2);
  if (json && json !== "{}") return <Output text={json} />;
  return <NoteOutput text="" empty={active ? "Still running" : "The agent reported no output"} />;
}

function Command({ text }: { text: string }) {
  return (
    <pre className="code-text overflow-x-auto px-3 py-2 text-fg [--code-line:18px] [--code-size:12px] wrap-anywhere whitespace-pre-wrap">
      <span aria-hidden className="text-faint select-none">
        ${" "}
      </span>
      <Painted tokens={highlight("command.sh", text)} />
    </pre>
  );
}

const Painted = ({ tokens }: { tokens: ReturnType<typeof highlight> }) => (
  <>{tokens.map((t, n) => (t.kind ? <span key={n} className={TOKEN[t.kind]}>{t.text}</span> : t.text))}</>
);

/** Lines of code with a gutter: a diff (`add`/`del`, folded stretches as `hunk`) or a file. */
export const CodeRows = memo(function CodeRows({ path, rows, limit }: { path: string; rows: DiffRow[]; limit: number }) {
  const [all, setAll] = useState(false);
  const shown = all || rows.length <= limit + 5 ? rows : rows.slice(0, limit);
  const painted = useMemo(() => paint(path, rows), [path, rows]);
  const numbered = rows.some((r) => r.new !== undefined || r.old !== undefined);
  const width = `${String(Math.max(0, ...rows.map((r) => r.new ?? r.old ?? 0))).length + 1}ch`;
  // A new file: all of it is added, which a green page would only shout.
  const created = rows.every((r) => r.kind === "add");
  return (
    <div className="code-text py-1 [--code-line:18px] [--code-size:12px]" data-testid="code-rows">
      {shown.map((r, i) =>
        r.kind === "hunk" ? (
          <div key={i} className="my-0.5 bg-fg/[0.04] px-3 font-sans text-xs/[20px] tracking-normal text-faint select-none">
            {r.text}
          </div>
        ) : (
          <div key={i} data-kind={r.kind} className={cx("flex", r.kind === "add" ? !created && "bg-ok/10" : r.kind === "del" && "bg-err/[0.09]")}>
            {numbered ? (
              <span style={{ width }} className="box-content shrink-0 pr-2 pl-2 text-right text-ghost select-none">
                {r.kind === "del" ? r.old : r.new}
              </span>
            ) : (
              <span className="w-2 shrink-0" />
            )}
            <span aria-hidden className={cx("w-4 shrink-0 select-none", r.kind === "add" ? "text-ok" : "text-err")}>
              {r.kind === "add" ? "+" : r.kind === "del" ? "−" : ""}
            </span>
            <span className="min-w-0 flex-1 pr-3 [overflow-wrap:anywhere] whitespace-pre-wrap">{painted[i].length ? <Painted tokens={painted[i]} /> : " "}</span>
          </div>
        ),
      )}
      {shown.length < rows.length ? (
        <button type="button" data-expand="" onClick={() => setAll(true)} className="mt-0.5 w-full px-3 py-1 text-left font-sans text-xs tracking-normal text-faint hover:text-fg pointer-coarse:min-h-11">
          Show all {rows.length} lines
        </button>
      ) : null}
    </div>
  );
});

const TONE: Record<NonNullable<AnsiSpan["tone"]>, string> = { err: "text-err", ok: "text-ok", warn: "text-warn", faint: "text-faint" };

function Spans({ spans }: { spans: AnsiSpan[] }) {
  return <>{spans.map((s, i) => (s.tone || s.bold ? <span key={i} className={cx(s.tone ? TONE[s.tone] : s.bold && "text-fg", s.bold && "font-semibold")}>{s.text}</span> : s.text))}</>;
}

/** Most of what is printed that matters is at its end: long output shows that, with the beginning a press away. */
const TAIL = 24;

/** Proportional prose output for Turnout notes and non-code tool text: soft, readable, never monospace. */
function NoteOutput({ text, empty, bare = false }: { text: string; empty?: string; bare?: boolean }) {
  const [all, setAll] = useState(false);
  const lines = useMemo(() => text.split("\n"), [text]);
  const cut = !all && lines.length > TAIL + 6;
  const shown = cut ? lines.slice(0, TAIL).join("\n") : text;
  const inner = (
    <>
      <div className="max-h-[32rem] overflow-auto px-3.5 py-2.5 text-[12.5px] leading-[1.58] wrap-anywhere whitespace-pre-wrap text-muted">
        {text ? shown : <span className="text-faint">{empty}</span>}
      </div>
      {cut ? (
        <button type="button" data-expand="" onClick={() => setAll(true)} className="block w-full border-t border-line-soft px-3.5 py-1.5 text-left text-xs text-faint hover:text-fg pointer-coarse:min-h-11">
          Show all {lines.length} lines
        </button>
      ) : null}
    </>
  );
  if (bare) return <div className="border-t border-line-soft">{inner}</div>;
  return <div className={NOTE_BOX}>{inner}</div>;
}

function Output({
  text,
  empty,
  bare,
  tail,
  exit,
  divided,
}: {
  text: string;
  empty?: string;
  /** Inside a box already. */
  bare?: boolean;
  /** Cut from the start, not the end. */
  tail?: boolean;
  exit?: number;
  divided?: boolean;
}) {
  const [all, setAll] = useState(false);
  const lines = useMemo(() => text.split("\n"), [text]);
  const cut = !all && lines.length > TAIL + 6;
  const shown = cut ? (tail ? lines.slice(-TAIL) : lines.slice(0, TAIL)).join("\n") : text;
  const spans = useMemo(() => ansi(shown), [shown]);
  const more = cut ? (
    <button type="button" data-expand="" onClick={() => setAll(true)} className="block w-full px-3 py-1 text-left font-sans text-xs text-faint hover:text-fg pointer-coarse:min-h-11">
      {tail ? `Show ${lines.length - TAIL} earlier lines` : `Show all ${lines.length} lines`}
    </button>
  ) : null;
  const body = (
    <>
      {tail ? more : null}
      <pre className="max-h-[32rem] overflow-auto px-3 py-2 font-code text-xs leading-[1.55] wrap-anywhere whitespace-pre-wrap text-muted">
        {text ? <Spans spans={spans} /> : <span className="font-sans text-faint">{empty}</span>}
      </pre>
      {tail ? null : more}
      {exit !== undefined && exit !== 0 ? <p className="border-t border-line px-3 py-1 text-xs text-err">Exit code {exit}</p> : null}
    </>
  );
  if (bare) return <div className={cx(divided && "border-t border-line")}>{body}</div>;
  return <div className={BOX}>{body}</div>;
}

