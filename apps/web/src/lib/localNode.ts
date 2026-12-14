// Which node is "this computer", for choosing where chats run by default.
import { useEffect, useState } from "react";
import type { Node } from "../bindings";
import { getDaemonStatus, isTauri } from "./tauri";

/** A fresh install gets its node id only once the daemon has joined the Hub. */
const RETRY_MS = 2000;

/**
 * The computer chats run on unless the user picks another node. The desktop app asks its daemon.
 * A browser can't tell, so there it is the user's only computer. `null` = no such runner.
 */
export function useLocalNodeId(nodes: Node[]): string | null {
  const [own, setOwn] = useState<string | null>(null);
  useEffect(() => {
    if (!isTauri()) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let stopped = false;
    const ask = async () => {
      const id = await getDaemonStatus().then(
        (s) => s.node_id ?? null,
        () => null,
      );
      if (stopped) return;
      if (id) setOwn(id);
      else timer = setTimeout(() => void ask(), RETRY_MS);
    };
    void ask();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, []);

  const computers = nodes.filter((n) => n.isolation_tier === "host" && n.capabilities.runner);
  if (isTauri()) return computers.find((n) => n.id === own)?.id ?? null;
  return computers.length === 1 ? computers[0].id : null;
}
