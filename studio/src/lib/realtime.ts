import { currentDatabase, getToken, serverUrl } from "./api";

export interface ChangeMessage {
  type: "change";
  subscription: string;
  table: string;
  op: "INSERT" | "UPDATE" | "DELETE";
  new: Record<string, unknown> | null;
  old: Record<string, unknown> | null;
  ts: string;
}

type Handler = (m: ChangeMessage) => void;
export type RealtimeStatus = "connecting" | "open" | "closed";

/** Single shared WebSocket with automatic reconnect and re-subscription. */
class RealtimeClient {
  private ws: WebSocket | null = null;
  private subs = new Map<string, { table: string; filter?: string; handler: Handler }>();
  private statusListeners = new Set<(s: RealtimeStatus) => void>();
  private retry = 0;
  private timer: number | null = null;
  private counter = 0;
  status: RealtimeStatus = "closed";

  private setStatus(s: RealtimeStatus) {
    this.status = s;
    this.statusListeners.forEach((l) => l(s));
  }

  onStatus(fn: (s: RealtimeStatus) => void) {
    this.statusListeners.add(fn);
    fn(this.status);
    return () => this.statusListeners.delete(fn);
  }

  private url() {
    const base = serverUrl() || window.location.origin;
    const u = new URL(`${base}/v1/realtime`);
    u.protocol = u.protocol === "https:" ? "wss:" : "ws:";
    u.searchParams.set("token", getToken() ?? "");
    u.searchParams.set("db", currentDatabase());
    return u.toString();
  }

  private ensure() {
    if (this.ws && (this.ws.readyState === WebSocket.OPEN || this.ws.readyState === WebSocket.CONNECTING)) return;
    if (!getToken()) return;
    this.setStatus("connecting");
    const ws = new WebSocket(this.url());
    this.ws = ws;
    ws.onopen = () => {
      this.retry = 0;
      this.setStatus("open");
      for (const [id, s] of this.subs) this.send({ type: "subscribe", id, table: s.table, filter: s.filter });
    };
    ws.onmessage = (e) => {
      try {
        const m = JSON.parse(e.data);
        if (m.type === "change") this.subs.get(m.subscription)?.handler(m);
      } catch {
        /* ignore malformed frames */
      }
    };
    ws.onclose = () => {
      this.ws = null;
      this.setStatus("closed");
      if (this.subs.size > 0) this.schedule();
    };
  }

  private schedule() {
    if (this.timer) return;
    const delay = Math.min(15000, 500 * 2 ** this.retry++);
    this.timer = window.setTimeout(() => {
      this.timer = null;
      this.ensure();
    }, delay);
  }

  private send(m: unknown) {
    if (this.ws?.readyState === WebSocket.OPEN) this.ws.send(JSON.stringify(m));
  }

  subscribe(table: string, handler: Handler, filter?: string): () => void {
    const id = `s${++this.counter}`;
    this.subs.set(id, { table, filter, handler });
    this.ensure();
    this.send({ type: "subscribe", id, table, filter });
    return () => {
      this.subs.delete(id);
      this.send({ type: "unsubscribe", id });
      if (this.subs.size === 0) {
        this.ws?.close();
      }
    };
  }

  disconnect() {
    this.subs.clear();
    this.ws?.close();
  }
}

export const realtime = new RealtimeClient();
