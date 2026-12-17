// What an agent offers as `/commands`, from the Hub (`GET /agent-commands`): on the chat's node, else where it was last
// reported. The Hub keeps the list, so it is there before a session exists, and offline it comes from the copy of the
// last answer (`api/client.ts::through`). Reloads when a node reports another list.
import { useEffect, useState } from "react";
import type { AgentCommand, BlockId, HarnessKind, NodeId } from "../../bindings";
import { api } from "../../api/client";
import { useApp } from "../../store/app";

const NONE: AgentCommand[] = [];

export function useAgentCommands(harness: HarnessKind, on: { nodeId?: NodeId | null; blockId?: BlockId | null } = {}): AgentCommand[] {
  const rev = useApp((s) => s.commandsRev);
  const [got, setGot] = useState<{ key: string; list: AgentCommand[] } | null>(null);
  const { nodeId, blockId } = on;
  const key = `${harness}:${nodeId ?? ""}:${blockId ?? ""}`;
  useEffect(() => {
    let live = true;
    api.agentCommands(harness, { nodeId, blockId }).then(
      (c) => live && setGot({ key, list: c.commands }),
      () => {
        /* Not known: Turnout's own commands are still there. */
      },
    );
    return () => {
      live = false;
    };
  }, [harness, nodeId, blockId, key, rev]);
  return got?.key === key ? got.list : NONE;
}
