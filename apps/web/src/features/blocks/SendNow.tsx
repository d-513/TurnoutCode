// "Send now" on a message that waits for the agent's turn to end: the agent takes it at its next tool boundary.
// Only offered when the agent says it can (`Work.can_steer`); the Hub says why when it can't.
import { useState } from "react";
import type { BlockId, SessionEventId } from "../../bindings";
import { steerMessage } from "../../store/app";
import { Button } from "../../components/ui";

export function SendNow({ blockId, eventId }: { blockId: BlockId; eventId: SessionEventId }) {
  const [busy, setBusy] = useState(false);
  return (
    <Button
      variant="ghost"
      size="xs"
      busy={busy}
      title="Give it to the agent now, at its next step, instead of when the turn ends"
      onClick={async () => {
        setBusy(true);
        await steerMessage(blockId, eventId).catch(() => {});
        setBusy(false);
      }}
    >
      Send now
    </Button>
  );
}
