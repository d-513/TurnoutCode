// An agent asks for a credential (`request_credential`): the chat stops here until the user
// allows or denies it, or the agent's turn ends (then an answer goes with the next message). Allowing hands it to this chat only; Settings → Credentials says where it is.
import { useState } from "react";
import type { BlockId } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { Button, cx } from "../../components/ui";
import type { ItemOf } from "../../lib/timeline";
import { harnessLabel } from "../../lib/format";
import { notify } from "../../store/app";
import { Gate, Mark } from "./EventStream";

export function CredentialRequest({ blockId, it }: { blockId: BlockId; it: ItemOf<"credential"> }) {
  const [busy, setBusy] = useState<"allow" | "deny" | null>(null);
  const p = it.payload;
  const answer = async (allow: boolean) => {
    setBusy(allow ? "allow" : "deny");
    try {
      await api.answerCredential(blockId, p.request_id, allow);
    } catch (e) {
      notify("error", errorMessage(e));
    } finally {
      setBusy(null);
    }
  };

  if (it.resolution || it.replaced) {
    const allowed = it.resolution?.allowed ?? null;
    return (
      <div className="flex items-baseline gap-4 text-sm leading-6">
        <Mark>
          <span className="ml-[7px] h-px w-[7px] bg-faint" />
        </Mark>
        <span className="min-w-0 truncate text-muted">
          Credential <span className="text-fg">{p.name}</span>
        </span>
        <span className={cx("ml-auto shrink-0 text-xs", allowed === false ? "text-err" : "text-faint")}>
          {allowed === null ? "Asked again below" : allowed ? "Given" : "Denied"}
        </span>
      </div>
    );
  }

  if (it.stopped) {
    return (
      <div className="flex flex-wrap items-baseline gap-x-4 gap-y-1 text-sm leading-6">
        <Mark>
          <span className="ml-[7px] h-px w-[7px] bg-faint" />
        </Mark>
        <span className="min-w-0 truncate text-muted">
          Credential <span className="text-fg">{p.name}</span>: the agent stopped waiting
        </span>
        <span className="ml-auto flex shrink-0 gap-1">
          <Button size="sm" busy={busy === "allow"} disabled={!!busy} onClick={() => void answer(true)}>
            Give it with the next message
          </Button>
          <Button size="sm" variant="ghost" busy={busy === "deny"} disabled={!!busy} onClick={() => void answer(false)}>
            Deny
          </Button>
        </span>
      </div>
    );
  }

  return (
    <Gate
      label="Needs you"
      title={`The agent asks for the credential “${p.name}”:`}
      actions={
        <>
          <Button variant="primary" busy={busy === "allow"} disabled={!!busy} onClick={() => void answer(true)}>
            Give it to this chat
          </Button>
          <Button variant="ghost" busy={busy === "deny"} disabled={!!busy} onClick={() => void answer(false)}>
            Deny
          </Button>
        </>
      }
    >
      <p className="mt-1 text-pretty text-fg">“{p.reason}”</p>
      <p className="mt-1 text-xs text-muted">
        {p.tool === "custom" ? "A credential of yours" : `For ${toolName(p.tool)}`}. It goes into a private folder of this chat and is gone when the chat leaves
        its node. <a className="underline" href="#/settings/credentials">Credentials</a>
      </p>
    </Gate>
  );
}

function toolName(tool: string): string {
  const agent = ["claude_code", "codex", "gemini", "antigravity", "opencode"].includes(tool);
  return agent ? harnessLabel(tool as Parameters<typeof harnessLabel>[0]) : tool;
}
