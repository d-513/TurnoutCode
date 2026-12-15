// Find and replace, floating over the top right corner of the editor.
import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import { createRoot } from "react-dom/client";
import { closeSearchPanel, findNext, findPrevious, getSearchQuery, replaceAll, replaceNext, SearchQuery, setSearchQuery } from "@codemirror/search";
import type { EditorView, Panel } from "@codemirror/view";
import { cx, IconButton } from "../../../components/ui";
import { TextField } from "../../../components/form";
import { IconArrowDown, IconArrowUp, IconChevron, IconX } from "../../../components/icons";
import { keys } from "../keys";
import { SearchToggles, type MatchOptions } from "../SearchToggles";

/** Counting stops here; more matches than this is "many" anyway. */
const MAX_COUNT = 2000;

function count(view: EditorView, q: SearchQuery): { at: number; total: number } {
  if (!q.search || !q.valid) return { at: 0, total: 0 };
  const { main } = view.state.selection;
  const cursor = q.getCursor(view.state);
  let at = 0;
  let total = 0;
  for (let r = cursor.next(); !r.done && total < MAX_COUNT; r = cursor.next()) {
    total++;
    if (r.value.from === main.from && r.value.to === main.to) at = total;
  }
  return { at, total };
}

function Find({ view, version }: { view: EditorView; version: number }) {
  const [q, setQ] = useState(() => getSearchQuery(view.state));
  const [replacing, setReplacing] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const readOnly = view.state.readOnly;
  useEffect(() => {
    input.current?.focus();
    input.current?.select();
  }, []);
  // Ctrl+F with something selected searches for that.
  const outside = getSearchQuery(view.state);
  useEffect(() => {
    if (!outside.eq(q)) setQ(outside);
  }, [version]);

  const change = (o: Partial<MatchOptions & { search: string; replace: string }>) => {
    const next = new SearchQuery({ search: q.search, replace: q.replace, caseSensitive: q.caseSensitive, wholeWord: q.wholeWord, regexp: q.regexp, literal: !(o.regexp ?? q.regexp), ...o });
    setQ(next);
    view.dispatch({ effects: setSearchQuery.of(next) });
  };
  const { at, total } = count(view, q);
  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      closeSearchPanel(view);
      view.focus();
    } else if (e.key === "F3" || ((e.metaKey || e.ctrlKey) && e.key === "g")) {
      e.preventDefault();
      (e.shiftKey ? findPrevious : findNext)(view);
    }
  };
  const none = !!q.search && q.valid && !total;

  return (
    <div
      role="search"
      aria-label="Find in this file"
      onKeyDown={onKey}
      style={{ "--control-h": "26px" } as React.CSSProperties}
      className="flex w-[min(27rem,calc(100vw-28px))] items-start gap-1 rounded-b-lg bg-overlay py-1 pr-1 pl-0.5 font-sans text-sm tracking-normal shadow-pop pointer-coarse:[--control-h:36px]!"
    >
      <button
        type="button"
        aria-label="Replace"
        aria-expanded={replacing}
        title="Replace"
        disabled={readOnly}
        onClick={() => setReplacing((r) => !r)}
        className={cx("flex w-[18px] shrink-0 items-center justify-center self-stretch rounded-sm text-faint hover:bg-fg/[0.06] hover:text-fg", readOnly && "invisible")}
      >
        <IconChevron size={12} className={cx(replacing && "rotate-90")} />
      </button>
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        <div className="flex items-center gap-1">
          <TextField
            ref={input}
            mono
            main-field="true"
            aria-label="Find"
            placeholder="Find"
            invalid={!q.valid && !!q.search}
            value={q.search}
            onValue={(search) => change({ search })}
            onKeyDown={(e) => {
              if (e.key !== "Enter") return;
              e.preventDefault();
              (e.shiftKey ? findPrevious : findNext)(view);
            }}
            inputClassName="px-2!"
            suffix={<SearchToggles value={q} onChange={change} />}
          />
          <span className={cx("w-[68px] shrink-0 truncate px-1 text-xs tabular-nums", none ? "text-err" : "text-faint")} role="status">
            {!q.search ? "" : !q.valid ? "Not valid" : none ? "Nothing" : `${at ? `${at} of ` : ""}${total >= MAX_COUNT ? `${MAX_COUNT}+` : total}`}
          </span>
          <IconButton label="Previous match" title={`Previous match (${keys("Shift+Enter")})`} tooltip={false} size="xs" disabled={!total} onClick={() => findPrevious(view)}>
            <IconArrowUp size={14} />
          </IconButton>
          <IconButton label="Next match" title={`Next match (${keys("Enter")})`} tooltip={false} size="xs" disabled={!total} onClick={() => findNext(view)}>
            <IconArrowDown size={14} />
          </IconButton>
          <IconButton
            label="Close"
            title={`Close (${keys("Escape")})`}
            tooltip={false}
            size="xs"
            onClick={() => {
              closeSearchPanel(view);
              view.focus();
            }}
          >
            <IconX size={14} />
          </IconButton>
        </div>
        {replacing && !readOnly ? (
          <div className="flex items-center gap-1">
            <TextField
              mono
              autoFocus
              aria-label="Replace with"
              placeholder="Replace"
              value={q.replace}
              onValue={(replace) => change({ replace })}
              onKeyDown={(e) => {
                if (e.key !== "Enter") return;
                e.preventDefault();
                replaceNext(view);
              }}
              inputClassName="px-2!"
            />
            <button type="button" disabled={!total} onClick={() => replaceNext(view)} className="h-6 shrink-0 rounded-sm px-2 text-xs text-fg hover:bg-fg/[0.06] disabled:text-faint">
              Replace
            </button>
            <button type="button" disabled={!total} onClick={() => replaceAll(view)} className="h-6 shrink-0 rounded-sm px-2 text-xs text-fg hover:bg-fg/[0.06] disabled:text-faint">
              All
            </button>
          </div>
        ) : null}
      </div>
    </div>
  );
}

export function createFindPanel(view: EditorView): Panel {
  const dom = document.createElement("div");
  const root = createRoot(dom);
  let version = 0;
  const render = () => root.render(<Find view={view} version={version} />);
  render();
  return {
    dom,
    top: true,
    update(u) {
      if (u.docChanged || u.selectionSet || u.transactions.some((t) => t.effects.some((e) => e.is(setSearchQuery))) || u.startState.readOnly !== u.state.readOnly) {
        version++;
        render();
      }
    },
    // Not while React is rendering whoever removed the editor.
    destroy: () => setTimeout(() => root.unmount(), 0),
  };
}
