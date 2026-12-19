// Renaming a chat. One dialog, asked for from the chat's menu, a double click on its title in the top
// bar and the timeline's chat menu (`requestRename`); `RenameHost` (once, in the app) shows it. The
// name is the user's own: nothing automatic (the agent's title, the helper's) replaces it after this.
import { useState, useSyncExternalStore } from "react";
import type { Block } from "../../bindings";
import { NEEDS_HUB, useHubLink } from "../../api/hub";
import { TextField } from "../../components/form";
import { Button, Modal } from "../../components/ui";
import { updateBlock, useApp } from "../../store/app";

/** The longest title the Hub keeps. */
export const TITLE_MAX = 200;

let asked: string | null = null;
const listeners = new Set<() => void>();
const subscribe = (f: () => void) => (listeners.add(f), () => void listeners.delete(f));

/** Open the rename dialog of this chat. */
export function requestRename(blockId: string | null) {
  asked = blockId;
  listeners.forEach((f) => f());
}

/** What may be saved: the trimmed name, or why not (`null` = fine). */
export function titleProblem(text: string, current: string): string | null {
  const t = text.trim();
  if (!t) return "A chat needs a name.";
  if (t.length > TITLE_MAX) return `At most ${TITLE_MAX} characters.`;
  return t === current ? "That is the name already." : null;
}

export function RenameHost() {
  const id = useSyncExternalStore(subscribe, () => asked);
  const block = useApp((s) => {
    if (!id) return undefined;
    const open = s.details[id]?.block;
    if (open) return open;
    for (const g of Object.values(s.graphs)) for (const l of g.lanes) for (const b of l.blocks) if (b.id === id) return b;
    return undefined;
  });
  if (!id || !block) return null;
  return <RenameChatDialog key={id} block={block} onClose={() => requestRename(null)} />;
}

export function RenameChatDialog({ block, onClose }: { block: Pick<Block, "id" | "title">; onClose: () => void }) {
  const [text, setText] = useState(block.title);
  const [busy, setBusy] = useState(false);
  const offline = useHubLink().state === "offline";
  const problem = titleProblem(text, block.title);
  // Saving the same name is not an error to show, only nothing to do.
  const shown = text.trim() && text.trim() === block.title ? null : problem;
  const save = async () => {
    if (problem || offline || busy) return;
    setBusy(true);
    try {
      await updateBlock(block.id, { title: text.trim() }, "Rename chat");
      onClose();
    } catch {
      setBusy(false);
    }
  };
  return (
    <Modal
      title="Rename chat"
      size="sm"
      description={offline ? NEEDS_HUB : "Your name stays: the agent and Turnout won't change it."}
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" busy={busy} disabled={!!problem || offline} title={offline ? NEEDS_HUB : undefined} onClick={() => void save()}>
            Save
          </Button>
        </>
      }
    >
      <TextField
        autoFocus
        aria-label="Chat name"
        value={text}
        maxLength={TITLE_MAX + 20}
        invalid={!!shown}
        disabled={offline}
        onFocus={(e) => e.currentTarget.select()}
        onValue={setText}
        onKeyDown={(e) => {
          if (e.key === "Enter" && !e.nativeEvent.isComposing) {
            e.preventDefault();
            void save();
          }
        }}
      />
      {shown ? (
        <p role="alert" className="mt-2 text-xs text-err">
          {shown}
        </p>
      ) : null}
    </Modal>
  );
}
