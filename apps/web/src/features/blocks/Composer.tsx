// Prompt composer: Enter to send (Shift+Enter newline), disabled for finished blocks. OWNER: W5.
import { useState, type FormEvent, type KeyboardEvent } from "react";
import type { BlockId } from "../../bindings";
import { sendPrompt } from "../../store/app";
import { Button } from "../../components/ui";
import { IconSend } from "../../components/icons";

export function Composer({ blockId, disabled, placeholder }: { blockId: BlockId; disabled?: boolean; placeholder?: string }) {
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);

  async function submit(e?: FormEvent) {
    e?.preventDefault();
    const t = text.trim();
    if (!t || busy) return;
    setBusy(true);
    try {
      await sendPrompt(blockId, t);
      setText("");
    } catch {
      /* toast shown; keep the draft */
    } finally {
      setBusy(false);
    }
  }

  const onKey = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault();
      void submit();
    }
  };

  return (
    <form onSubmit={submit} className="border-t border-line bg-surface px-3 py-2.5 md:px-6">
      <div className="mx-auto flex max-w-3xl items-end gap-2">
        <textarea
          aria-label="Prompt"
          rows={Math.min(8, Math.max(1, text.split("\n").length))}
          value={text}
          disabled={disabled}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={onKey}
          placeholder={placeholder ?? "Message the agent…  (Enter to send, Shift+Enter for newline)"}
          className="min-h-9 flex-1 resize-none rounded-md border border-line-strong bg-bg px-3 py-2 text-[13px] placeholder:text-faint focus:border-accent/60 focus:outline-none disabled:opacity-50"
        />
        <Button type="submit" variant="primary" className="h-9" busy={busy} disabled={disabled || !text.trim()} aria-label="Send">
          {busy ? null : <IconSend size={15} />}
        </Button>
      </div>
    </form>
  );
}
