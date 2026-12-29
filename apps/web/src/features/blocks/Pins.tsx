// Pinned messages: the conversation's track with only those stops on it. In the left margin if there is room for
// it, otherwise one line on top of the conversation that opens to the list.
import { useRef, useState } from "react";
import type { BlockId } from "../../bindings";
import { pinMessage } from "../../store/app";
import { excerpt, type ItemOf } from "../../lib/timeline";
import { AgentLogo } from "../../components/AgentLogo";
import { Popover } from "../../components/Popover";
import { cx, IconButton } from "../../components/ui";
import { IconChevronDown, IconPin, IconUser, IconX } from "../../components/icons";

export type Pin = { event: string; it: ItemOf<"user" | "agent"> };

export function Pins({ blockId, pins, onJump }: { blockId: BlockId; pins: Pin[]; onJump: (p: Pin) => void }) {
  if (!pins.length) return null;
  return (
    <>
      <nav aria-label="Pinned messages" className="pins-aside scrollbar-none">
        <p className="mb-2 text-xs text-faint">Pinned</p>
        <PinList blockId={blockId} pins={pins} onJump={onJump} />
      </nav>
      <PinLine blockId={blockId} pins={pins} onJump={onJump} />
    </>
  );
}

function PinLine({ blockId, pins, onJump }: { blockId: BlockId; pins: Pin[]; onJump: (p: Pin) => void }) {
  const [open, setOpen] = useState(false);
  const line = useRef<HTMLButtonElement>(null);
  const one = pins.length === 1;
  return (
    <div className="pins-line shrink-0 border-b border-line">
      <button
        ref={line}
        type="button"
        aria-label={one ? `Pinned: ${excerpt(pins[0].it.payload.text)}` : `${pins.length} pinned messages`}
        aria-expanded={one ? undefined : open}
        onClick={() => (one ? onJump(pins[0]) : setOpen((o) => !o))}
        className="chat-col flex h-9 items-center text-left text-[13px] text-muted hover:text-fg focus-visible:shadow-none focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent pointer-coarse:h-11"
      >
        {/* On the track's axis. */}
        <span className="flex w-8 shrink-0">
          <IconPin size={15} className="text-faint" />
        </span>
        <span className="min-w-0 flex-1 truncate">{excerpt(pins.at(-1)!.it.payload.text)}</span>
        {one ? null : (
          <span className="ml-4 inline-flex shrink-0 items-center gap-1.5 text-xs text-faint">
            {pins.length} pinned
            <IconChevronDown size={12} className={cx("transition-transform duration-150", open && "rotate-180")} />
          </span>
        )}
      </button>
      {open && !one ? (
        <Popover anchor={line} onClose={() => setOpen(false)} className="pins-pop w-[min(47rem,calc(100vw-1rem))] px-2! py-2! md:px-6!">
          <PinList
            blockId={blockId}
            pins={pins}
            onJump={(p) => {
              setOpen(false);
              onJump(p);
            }}
          />
        </Popover>
      ) : null}
    </div>
  );
}

function PinList({ blockId, pins, onJump }: { blockId: BlockId; pins: Pin[]; onJump: (p: Pin) => void }) {
  return (
    <ol className="pin-list">
      {pins.map((p) => (
        <li key={p.event} className="group/pin relative flex items-start">
          <button type="button" onClick={() => onJump(p)} className="flex min-w-0 flex-1 rounded-md py-1.5 text-left pointer-coarse:py-3">
            <span className="flex h-[18px] w-[15px] shrink-0 items-center justify-center">
              {p.it.kind === "user" ? (
                <span className="pin-stop text-fg">
                  <IconUser size={13} />
                </span>
              ) : (
                <span className="pin-stop">
                  <AgentLogo agent={p.it.payload.harness} size={13} />
                </span>
              )}
            </span>
            <span className="ml-2.5 line-clamp-2 min-w-0 flex-1 text-[13px] leading-[18px] pointer-coarse:mr-9 wrap-anywhere text-muted group-hover/pin:text-fg">
              <span className="sr-only">{p.it.kind === "user" ? "You: " : "Agent: "}</span>
              {excerpt(p.it.payload.text)}
            </span>
          </button>
          <span className="absolute top-[3px] right-0 opacity-0 group-hover/pin:opacity-100 has-focus-visible:opacity-100 pointer-coarse:top-2.5 pointer-coarse:opacity-100">
            <IconButton label="Unpin" tooltip={false} title="Unpin" size="xs" onClick={() => void pinMessage(blockId, p.event, false)} className="bg-(--pin-bg) text-faint">
              <IconX size={12} />
            </IconButton>
          </span>
        </li>
      ))}
    </ol>
  );
}
