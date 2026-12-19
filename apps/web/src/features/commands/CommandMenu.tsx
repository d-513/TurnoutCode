// The list of `/commands` that opens when a message begins with a slash. Used by both message bars: the bar gives its
// text, its field and the commands on offer, and asks the menu first about every key. Arrows move, Tab or Enter complete
// (Enter on a whole command that takes nothing sends it), Escape closes until the text changes.
import { useEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactNode, type RefObject } from "react";
import type { HarnessKind } from "../../bindings";
import { AgentLogo } from "../../components/AgentLogo";
import { Popover } from "../../components/Popover";
import { cx } from "../../components/ui";
import { harnessLabel } from "../../lib/format";
import { commandQuery, completion, filterCommands, type Command } from "../../lib/commands";
import { STEPS } from "../../lib/steps";

export function useCommandMenu({
  text,
  onText,
  field,
  commands,
  agent,
}: {
  text: string;
  onText: (text: string) => void;
  field: RefObject<HTMLTextAreaElement | null>;
  commands: Command[];
  /** Whose commands the second group is. */
  agent: HarnessKind;
}): { menu: ReactNode; open: boolean; onKeyDown: (e: KeyboardEvent) => boolean; onFocus: () => void; onBlur: () => void } {
  const query = commandQuery(text);
  const matches = useMemo(() => (query === null ? [] : filterCommands(commands, query)), [commands, query]);
  const [dismissed, setDismissed] = useState<string | null>(null);
  const [focused, setFocused] = useState(false);
  const [active, setActive] = useState(0);
  useEffect(() => setActive(0), [query]);
  const open = focused && query !== null && dismissed !== text && matches.length > 0;
  const at = Math.min(active, matches.length - 1);

  const pick = (c: Command) => {
    onText(completion(c));
    field.current?.focus();
  };
  const onKeyDown = (e: KeyboardEvent): boolean => {
    if (!open || e.nativeEvent.isComposing) return false;
    const c = matches[at];
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      setActive((at + (e.key === "ArrowDown" ? 1 : -1) + matches.length) % matches.length);
      return true;
    }
    if (e.key === "Tab" && !e.shiftKey) {
      e.preventDefault();
      pick(c);
      return true;
    }
    if (e.key === "Enter" && !e.shiftKey && !e.ctrlKey && !e.metaKey) {
      // A command that is all there and takes nothing goes as it is; otherwise Enter completes it
      // (a step is chosen by completing it, and then Enter sends it).
      if (c.name === query && !c.hint && !STEPS.some((s) => c.source === "turnout" && s.kind === c.name)) return false;
      e.preventDefault();
      pick(c);
      return true;
    }
    return false;
  };

  return {
    open,
    onKeyDown,
    onFocus: () => setFocused(true),
    onBlur: () => setFocused(false),
    menu: open ? <CommandList field={field} matches={matches} active={at} agent={agent} onActive={setActive} onPick={pick} onClose={() => setDismissed(text)} /> : null,
  };
}

function CommandList({
  field,
  matches,
  active,
  agent,
  onActive,
  onPick,
  onClose,
}: {
  field: RefObject<HTMLTextAreaElement | null>;
  matches: Command[];
  active: number;
  agent: HarnessKind;
  onActive: (i: number) => void;
  onPick: (c: Command) => void;
  onClose: () => void;
}) {
  const list = useRef<HTMLDivElement>(null);
  // Next to the whole bar (`data-bar`, else its form), not only its text: it must not cover the controls under the text.
  const anchor = useRef<HTMLElement | null>(null);
  anchor.current = field.current?.closest<HTMLElement>("[data-bar], form") ?? field.current;
  useEffect(() => {
    list.current?.querySelector('[data-active="true"]')?.scrollIntoView?.({ block: "nearest" });
  }, [active]);
  return (
    <Popover anchor={anchor} anchored onClose={onClose} className="w-[min(34rem,calc(100vw-1rem))]">
      <div ref={list} role="listbox" aria-label="Commands">
        {matches.map((c, i) => (
          <div key={`${c.source}:${c.name}`}>
            {i === 0 || matches[i - 1].source !== c.source ? <Group source={c.source} agent={agent} /> : null}
            <div
              role="option"
              aria-selected={i === active}
              data-active={i === active}
              // The text field keeps the focus: the menu is only a way of typing.
              onMouseDown={(e) => e.preventDefault()}
              onMouseMove={() => active !== i && onActive(i)}
              onClick={() => onPick(c)}
              className={cx("flex cursor-pointer items-baseline gap-2 rounded-md px-2 py-1.5 text-sm pointer-coarse:py-2.5", i === active && "bg-fg/[0.06]")}
            >
              <span className="shrink-0 font-mono text-xs leading-5 text-fg">/{c.name}</span>
              {c.hint ? <span className="shrink-0 font-mono text-xs leading-5 text-faint">{c.hint}</span> : null}
              <span className="min-w-0 flex-1 truncate text-2xs leading-4 text-muted" title={c.description}>
                {c.description}
              </span>
            </div>
          </div>
        ))}
      </div>
    </Popover>
  );
}

function Group({ source, agent }: { source: Command["source"]; agent: HarnessKind }) {
  return (
    <p className="flex items-center gap-1.5 px-2 pt-1.5 pb-0.5 text-2xs leading-4 text-faint">
      {source === "agent" ? <AgentLogo agent={agent} size={12} mono /> : null}
      {source === "agent" ? harnessLabel(agent) : "Turnout"}
    </p>
  );
}
