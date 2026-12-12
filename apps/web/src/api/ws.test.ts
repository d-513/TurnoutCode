import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { connectEvents, type ConnectionStatus } from "./ws";

class FakeSocket {
  static all: FakeSocket[] = [];
  onopen: (() => void) | null = null;
  onmessage: ((m: { data: unknown }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  closed = false;
  constructor(public url: string) {
    FakeSocket.all.push(this);
  }
  close() {
    if (this.closed) return;
    this.closed = true;
    this.onclose?.();
  }
}
const create = (url: string) => new FakeSocket(url) as unknown as WebSocket;

describe("connectEvents", () => {
  beforeEach(() => {
    FakeSocket.all = [];
    vi.useFakeTimers();
  });
  afterEach(() => vi.useRealTimers());

  it("parses JSON frames and ignores garbage", () => {
    const onEvent = vi.fn();
    const stop = connectEvents({ onEvent, createSocket: create });
    const s = FakeSocket.all[0];
    expect(s.url).toContain("/api/v1/ws?token=");
    s.onopen!();
    s.onmessage!({ data: JSON.stringify({ type: "hello", hub_version: "0.1.0" }) });
    s.onmessage!({ data: "{not json" });
    s.onmessage!({ data: new ArrayBuffer(2) });
    expect(onEvent).toHaveBeenCalledTimes(1);
    expect(onEvent).toHaveBeenCalledWith({ type: "hello", hub_version: "0.1.0" });
    stop();
  });

  it("reconnects with exponential backoff and fires onReconnect", () => {
    const statuses: ConnectionStatus[] = [];
    const onReconnect = vi.fn();
    const stop = connectEvents({
      onEvent: () => {},
      onStatus: (s) => statuses.push(s),
      onReconnect,
      createSocket: create,
      minDelay: 100,
      maxDelay: 1000,
    });
    FakeSocket.all[0].onopen!();
    FakeSocket.all[0].close();
    expect(FakeSocket.all).toHaveLength(1);
    vi.advanceTimersByTime(100);
    expect(FakeSocket.all).toHaveLength(2);
    FakeSocket.all[1].close(); // fails before open → backoff doubles
    vi.advanceTimersByTime(150);
    expect(FakeSocket.all).toHaveLength(2);
    vi.advanceTimersByTime(60);
    expect(FakeSocket.all).toHaveLength(3);
    FakeSocket.all[2].onopen!();
    expect(onReconnect).toHaveBeenCalledTimes(1);
    expect(statuses).toEqual(["connecting", "open", "closed", "connecting", "closed", "connecting", "open"]);
    stop();
  });

  it("stops reconnecting after dispose", () => {
    const stop = connectEvents({ onEvent: () => {}, createSocket: create, minDelay: 10 });
    stop();
    vi.advanceTimersByTime(1000);
    expect(FakeSocket.all).toHaveLength(1);
    expect(FakeSocket.all[0].closed).toBe(true);
  });
});
