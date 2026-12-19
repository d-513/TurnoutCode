// A WebSocket for tests: what was sent is kept, and the test plays the node.
export class FakeSocket {
  static all: FakeSocket[] = [];
  static OPEN = 1;
  readyState = 1;
  sent: string[] = [];
  onmessage: ((m: { data: unknown }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  onopen: (() => void) | null = null;
  closed = false;
  constructor(public url: string) {
    FakeSocket.all.push(this);
  }
  send(m: string) {
    this.sent.push(m);
  }
  close() {
    this.closed = true;
  }
  /** The node says something. */
  say(v: unknown) {
    this.onmessage?.({ data: JSON.stringify(v) });
  }
  /** The connection ends. */
  end() {
    this.onclose?.();
  }
}
