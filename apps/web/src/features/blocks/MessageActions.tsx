// What can be done with a message, in the margin to its right (`.msg-side` in index.css), where it covers nothing.
// Wide: a row of icons while the pointer is on the message. Otherwise one button with a menu: in the narrow margin,
// always there on touch screens, and everywhere for the keyboard.
import type { ReactNode } from "react";
import type { BlockId } from "../../bindings";
import { pinMessage } from "../../store/app";
import type { ItemOf } from "../../lib/timeline";
import { cx, IconButton, Menu, useCopied } from "../../components/ui";
import { IconCheck, IconCopy, IconEdit, IconPin, IconQuote, IconTrash } from "../../components/icons";
import { quote } from "./drafts";

export type Revising = { id: string; mode: "edit" | "delete" };

type Action = { label: string; icon: (size: number) => ReactNode; run: () => void; danger?: boolean };

export function MessageActions({
  blockId,
  it,
  pin,
  hover,
  readOnly,
  onRevise,
}: {
  blockId: BlockId;
  it: ItemOf<"user" | "agent">;
  /** The pinned event in this message. */
  pin: string | undefined;
  /** The pointer is on the message. */
  hover: boolean;
  readOnly: boolean;
  onRevise: (r: Revising) => void;
}) {
  const [copied, copy] = useCopied();
  const { text } = it.payload;
  const actions: Action[] = [
    { label: "Copy", icon: (s) => (copied ? <IconCheck size={s} /> : <IconCopy size={s} />), run: () => copy(text) },
    ...(readOnly ? [] : [{ label: "Quote", icon: (s: number) => <IconQuote size={s} />, run: () => quote(blockId, text) }]),
    // Text that is still being written can't be pinned yet.
    ...(it.ids.length ? [{ label: pin ? "Unpin" : "Pin", icon: (s: number) => <IconPin size={s} fill={pin ? "currentColor" : "none"} />, run: () => void pinMessage(blockId, pin ?? it.id, !pin) }] : []),
    ...(it.kind === "user" && !readOnly
      ? [
          { label: "Edit", icon: (s: number) => <IconEdit size={s} />, run: () => onRevise({ id: it.id, mode: "edit" }) },
          { label: "Delete", icon: (s: number) => <IconTrash size={s} />, run: () => onRevise({ id: it.id, mode: "delete" }), danger: true },
        ]
      : []),
  ];

  return (
    <div className={cx("msg-side", it.kind === "user" && "pt-2.5")} data-pinned={pin ? "" : undefined}>
      <div className="msg-sticky">
        <span className="msg-more">
          <Menu
            label="Message actions"
            size="xs"
            trigger={copied ? <IconCheck size={14} /> : pin ? <IconPin size={14} fill="currentColor" /> : <MoreGlyph />}
            items={actions.flatMap((a) => [
              ...(a.danger ? (["separator"] as const) : []),
              { label: a.label, icon: a.icon(14), danger: a.danger, onSelect: a.run },
            ])}
          />
        </span>
        {hover ? (
          <div className="msg-row" data-testid="message-row">
            {actions.map((a) => (
              <IconButton key={a.label} label={a.label} size="sm" tabIndex={-1} onClick={a.run} className={a.label === "Unpin" ? "text-fg!" : "text-faint"}>
                {a.icon(15)}
              </IconButton>
            ))}
          </div>
        ) : null}
      </div>
    </div>
  );
}

const MoreGlyph = () => (
  <svg width="14" height="14" viewBox="0 0 14 14" aria-hidden fill="currentColor">
    <path d="M6 1.5h2v2H6zM6 6h2v2H6zM6 10.5h2v2H6z" />
  </svg>
);
