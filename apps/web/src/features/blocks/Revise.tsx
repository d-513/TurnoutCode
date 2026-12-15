// Going back to an earlier message: write it anew, or take it out. Both drop what came after, so that is dimmed
// (`.track > li[data-cut]` in index.css) while the user decides.
import { useLayoutEffect, useState, type ReactNode } from "react";
import type { BlockId, ProjectId } from "../../bindings";
import { rewind } from "../../store/app";
import type { ItemOf } from "../../lib/timeline";
import { Button } from "../../components/ui";
import { PromptArea } from "../../components/form";
import { DraftAttachments, DropHint, openArtifact, useAttach } from "./Attachments";
import { changeDraft, dropDraft, useDraft, type DraftKey } from "./drafts";

export type Cut = {
  /** Anything after this message? */
  more: boolean;
  /** The agent is in the middle of a turn. */
  working: boolean;
  /** No agent has got this message yet, so it can go without anybody noticing. */
  waits: boolean;
};

const consequence = ({ more, working, waits }: Cut, what: string) =>
  `${more ? what : ""}${waits ? `${more ? "None of it has" : "It hasn't"} been sent yet.` : `${working ? "The agent stops. " : ""}Files stay as they are.`}`;

export function EditMessage({ projectId, blockId, it, cut, onDone }: { projectId: ProjectId; blockId: BlockId; it: ItemOf<"user">; cut: Cut; onDone: () => void }) {
  const key: DraftKey = `edit:${it.id}`;
  const { text, attachments, uploads } = useDraft(key);
  const files = useAttach(projectId, key);
  const [busy, setBusy] = useState(false);
  // Before the first paint, so the text is there when the field takes the focus.
  useLayoutEffect(() => {
    changeDraft(key, { text: it.payload.text, attachments: it.payload.attachments });
    return () => dropDraft(key);
  }, [key]);
  const ready = !uploads.some((u) => !u.error) && (!!text.trim() || attachments.length > 0);
  const send = async () => {
    if (!ready || busy) return;
    setBusy(true);
    await rewind(blockId, it.id, { text: text.trim(), attachments }).then(onDone, () => setBusy(false));
  };
  return (
    <>
      <div {...files.drop} className="relative rounded-md bg-field outline outline-field-line -outline-offset-1 focus-within:outline-faint">
        <PromptArea
          autoFocus
          aria-label="Edit message"
          value={text}
          onValue={(v) => changeDraft(key, { text: v })}
          onSubmit={() => void send()}
          onPaste={files.onPaste}
          maxHeight={400}
          onFocus={(e) => e.currentTarget.setSelectionRange(e.currentTarget.value.length, e.currentTarget.value.length)}
          onKeyDown={(e) => {
            if (e.key !== "Escape") return;
            e.preventDefault();
            onDone();
          }}
          className="px-3.5 pt-2.5 pb-1 leading-6!"
        />
        <DraftAttachments projectId={projectId} draftKey={key} onOpen={(p) => openArtifact(blockId, p)} className="px-3 pt-1 pb-1" />
        <Decide
          note={consequence(cut, "Everything after this message goes. ")}
          actions={
            <>
              {files.menu}
              <Button size="sm" variant="ghost" onClick={onDone}>
                Cancel
              </Button>
              <Button size="sm" variant="primary" busy={busy} disabled={!ready} onClick={() => void send()}>
                Send
              </Button>
            </>
          }
        />
        {files.over ? <DropHint /> : null}
      </div>
      {files.dialogs}
    </>
  );
}

export function ConfirmDelete({ blockId, it, cut, onDone }: { blockId: BlockId; it: ItemOf<"user">; cut: Cut; onDone: () => void }) {
  const [busy, setBusy] = useState(false);
  return (
    <div
      role="group"
      aria-label="Delete message"
      className="mt-2 rounded-md outline outline-line-strong -outline-offset-1"
      onKeyDown={(e) => {
        if (e.key === "Escape") onDone();
      }}
    >
      <Decide
        note={`${cut.more ? "Delete this message and everything after it?" : "Delete this message?"} ${consequence(cut, "")}`}
        actions={
          <>
            <Button size="sm" variant="ghost" onClick={onDone}>
              Cancel
            </Button>
            <Button
              size="sm"
              variant="danger"
              autoFocus
              busy={busy}
              onClick={() => {
                setBusy(true);
                void rewind(blockId, it.id, null).then(onDone, () => setBusy(false));
              }}
            >
              Delete
            </Button>
          </>
        }
      />
    </div>
  );
}

function Decide({ note, actions }: { note: string; actions: ReactNode }) {
  return (
    <div className="flex flex-wrap items-center justify-end gap-x-4 gap-y-1 py-2 pr-2 pl-3.5">
      <p className="min-w-40 flex-1 text-[13px] leading-5 text-pretty text-muted">{note}</p>
      <span className="flex items-center gap-1">{actions}</span>
    </div>
  );
}
