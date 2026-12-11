// Realtime ServerEvent stream (`GET /api/v1/ws?token=`). OWNER: W5.
import type { ServerEvent } from "../bindings";
import { API_PREFIX, getToken } from "./client";

export function connectEvents(onEvent: (ev: ServerEvent) => void): () => void {
  const proto = location.protocol === "https:" ? "wss" : "ws";
  const token = encodeURIComponent(getToken() ?? "");
  const ws = new WebSocket(`${proto}://${location.host}${API_PREFIX}/ws?token=${token}`);
  ws.onmessage = (m) => onEvent(JSON.parse(m.data as string) as ServerEvent);
  return () => ws.close();
}
