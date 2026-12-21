import {
  PRAXIS_PROTOCOL_VERSION,
  RPC_SUBSCRIPTIONS,
  type InitializeResult,
  type RpcMethodMap,
  type RpcMethodName,
  type RpcSubscriptionMap,
  type RpcSubscriptionName,
} from "./types.generated";

export type ConnectionState = "disconnected" | "connecting" | "connected" | "reconnecting";

export class RpcError extends Error {
  readonly code: number;
  readonly dataCode?: string;

  constructor(message: string, code: number, dataCode?: string) {
    super(message);
    this.name = "RpcError";
    this.code = code;
    this.dataCode = dataCode;
  }
}

export interface ActiveSubscription {
  readonly id: string;
  unsubscribe(): Promise<void>;
}

interface PendingRequest {
  resolve: (value: unknown) => void;
  reject: (err: Error) => void;
}

interface RawFrame {
  jsonrpc?: string;
  id?: number | string | null;
  method?: string;
  result?: unknown;
  error?: { code?: number; message?: string; data?: { code?: string } };
  params?: { subscription?: string | number; result?: unknown };
}

export class WsRpcClient {
  private ws: WebSocket | null = null;
  private state: ConnectionState = "disconnected";
  private initInfo: InitializeResult | null = null;
  private nextId = 1;
  private pending = new Map<string, PendingRequest>();
  private subscriptions = new Map<string, (payload: unknown) => void>();
  // Buffer notifications that arrive on the wire before the subscribe RPC reply assigns the id.
  private earlyNotifs = new Map<string, unknown[]>();
  private stateListeners = new Set<(state: ConnectionState, info: InitializeResult | null) => void>();
  private reconnectListeners = new Set<() => void>();
  private authLostListeners = new Set<() => void>();
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private reconnectAttempt = 0;
  private shouldRun = false;
  private connectPromise: Promise<InitializeResult> | null = null;

  constructor() {
    if (typeof window !== "undefined") {
      window.addEventListener("online", () => {
        if (this.shouldRun && this.state !== "connected") {
          this.scheduleReconnect(100);
        }
      });
      document.addEventListener("visibilitychange", () => {
        if (document.visibilityState === "visible" && this.shouldRun && this.state !== "connected") {
          this.scheduleReconnect(100);
        }
      });
    }
  }

  getState(): ConnectionState {
    return this.state;
  }

  getInitInfo(): InitializeResult | null {
    return this.initInfo;
  }

  onStateChange(listener: (state: ConnectionState, info: InitializeResult | null) => void): () => void {
    this.stateListeners.add(listener);
    listener(this.state, this.initInfo);
    return () => this.stateListeners.delete(listener);
  }

  onConnected(listener: () => void): () => void {
    this.reconnectListeners.add(listener);
    return () => this.reconnectListeners.delete(listener);
  }

  onAuthLost(listener: () => void): () => void {
    this.authLostListeners.add(listener);
    return () => this.authLostListeners.delete(listener);
  }

  start(): void {
    this.shouldRun = true;
    if (this.state === "disconnected") {
      void this.connect();
    }
  }

  stop(): void {
    this.shouldRun = false;
    if (this.reconnectTimer) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    this.teardownSocket(new Error("RPC client stopped"));
    this.setState("disconnected", null);
  }

  async ensureConnected(): Promise<InitializeResult> {
    if (this.state === "connected" && this.initInfo) {
      return this.initInfo;
    }
    if (this.connectPromise) {
      return this.connectPromise;
    }
    return this.connect();
  }

  async call<M extends RpcMethodName>(
    method: M,
    params?: RpcMethodMap[M]["params"],
  ): Promise<RpcMethodMap[M]["result"]> {
    await this.ensureConnected();
    return this.rawCall(method, params) as Promise<RpcMethodMap[M]["result"]>;
  }

  async subscribe<S extends RpcSubscriptionName>(
    method: S,
    params: RpcSubscriptionMap[S]["params"],
    onNotification: (payload: RpcSubscriptionMap[S]["notification"]) => void,
  ): Promise<ActiveSubscription> {
    await this.ensureConnected();
    const subIdRaw = await this.rawCall(method, params);
    const subId = String(subIdRaw);
    const handler = onNotification as (payload: unknown) => void;
    this.subscriptions.set(subId, handler);

    const buffered = this.earlyNotifs.get(subId);
    if (buffered) {
      this.earlyNotifs.delete(subId);
      for (const item of buffered) {
        handler(item);
      }
    }

    const unsubMethod = RPC_SUBSCRIPTIONS[method].unsubscribe;
    let unsubscribed = false;
    return {
      id: subId,
      unsubscribe: async () => {
        if (unsubscribed) return;
        unsubscribed = true;
        this.subscriptions.delete(subId);
        this.earlyNotifs.delete(subId);
        if (this.ws && this.ws.readyState === WebSocket.OPEN) {
          try {
            await this.rawCall(unsubMethod, [subIdRaw]);
          } catch {
            // Connection may already have closed; Daemon cleans up automatically.
          }
        }
      },
    };
  }

  private setState(next: ConnectionState, info: InitializeResult | null): void {
    this.state = next;
    this.initInfo = info;
    for (const listener of this.stateListeners) {
      listener(next, info);
    }
  }

  private wsUrl(): string {
    const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
    return `${proto}//${window.location.host}/ws`;
  }

  private connect(): Promise<InitializeResult> {
    if (this.connectPromise) return this.connectPromise;

    this.setState(this.reconnectAttempt > 0 ? "reconnecting" : "connecting", null);

    const p = new Promise<InitializeResult>((resolve, reject) => {
      const ws = new WebSocket(this.wsUrl());
      this.ws = ws;
      let settled = false;

      ws.onopen = async () => {
        try {
          const info = (await this.rawCall("initialize", {
            client: { name: "praxis-web", version: "0.5.1" },
          })) as InitializeResult;
          if (info.protocol !== PRAXIS_PROTOCOL_VERSION) {
            throw new Error(
              `Protocol version mismatch: daemon=${info.protocol}, client=${PRAXIS_PROTOCOL_VERSION}`,
            );
          }
          settled = true;
          this.reconnectAttempt = 0;
          this.setState("connected", info);
          for (const listener of this.reconnectListeners) {
            listener();
          }
          resolve(info);
        } catch (err) {
          settled = true;
          const error = err instanceof Error ? err : new Error(String(err));
          ws.close();
          reject(error);
        }
      };

      ws.onmessage = (event) => {
        this.handleMessage(String(event.data));
      };

      ws.onerror = () => {
        // Close event follows immediately and triggers reconnect/auth check.
      };

      ws.onclose = (ev) => {
        const wasCurrent = this.ws === ws;
        if (!wasCurrent) return;
        const err = new Error(`WebSocket closed (code=${ev.code})`);
        this.teardownSocket(err);
        if (!settled) {
          settled = true;
          reject(err);
        }
        if (this.shouldRun) {
          // Verify whether the failure was due to expired auth cookie.
          void fetch("/api/auth/status", { credentials: "same-origin" })
            .then((r) => (r.ok ? r.json() : null))
            .then((st: { authenticated?: boolean } | null) => {
              if (st && st.authenticated === false) {
                this.shouldRun = false;
                this.setState("disconnected", null);
                for (const l of this.authLostListeners) l();
                return;
              }
              this.setState("reconnecting", null);
              const delay = Math.min(10_000, 500 * Math.pow(1.6, this.reconnectAttempt));
              this.reconnectAttempt += 1;
              this.scheduleReconnect(delay);
            })
            .catch(() => {
              this.setState("reconnecting", null);
              const delay = Math.min(10_000, 500 * Math.pow(1.6, this.reconnectAttempt));
              this.reconnectAttempt += 1;
              this.scheduleReconnect(delay);
            });
        } else {
          this.setState("disconnected", null);
        }
      };
    });

    this.connectPromise = p.finally(() => {
      if (this.connectPromise === p) {
        this.connectPromise = null;
      }
    });
    return this.connectPromise;
  }

  private scheduleReconnect(delayMs: number): void {
    if (!this.shouldRun) return;
    if (this.reconnectTimer) clearTimeout(this.reconnectTimer);
    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      if (this.shouldRun && !this.ws) {
        void this.connect().catch(() => {});
      }
    }, delayMs);
  }

  private teardownSocket(error: Error): void {
    const ws = this.ws;
    this.ws = null;
    if (ws && (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING)) {
      try {
        ws.close();
      } catch {
        // ignore
      }
    }
    for (const req of this.pending.values()) {
      req.reject(error);
    }
    this.pending.clear();
    this.subscriptions.clear();
    this.earlyNotifs.clear();
  }

  private rawCall(method: string, params?: unknown): Promise<unknown> {
    return new Promise((resolve, reject) => {
      if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
        reject(new Error("WebSocket is not connected"));
        return;
      }
      const id = this.nextId++;
      const key = String(id);
      this.pending.set(key, { resolve, reject });
      const payload =
        params === undefined
          ? { jsonrpc: "2.0", id, method }
          : { jsonrpc: "2.0", id, method, params };
      try {
        this.ws.send(JSON.stringify(payload));
      } catch (err) {
        this.pending.delete(key);
        reject(err instanceof Error ? err : new Error(String(err)));
      }
    });
  }

  private handleMessage(raw: string): void {
    let msg: RawFrame;
    try {
      msg = JSON.parse(raw) as RawFrame;
    } catch {
      return;
    }
    if (msg.id !== undefined && msg.id !== null) {
      const key = String(msg.id);
      const pending = this.pending.get(key);
      if (!pending) return;
      this.pending.delete(key);
      if (msg.error) {
        pending.reject(
          new RpcError(
            msg.error.message || "RPC error",
            msg.error.code ?? -32000,
            msg.error.data?.code,
          ),
        );
      } else {
        pending.resolve(msg.result);
      }
      return;
    }

    if (msg.method && msg.params && msg.params.subscription !== undefined) {
      const subId = String(msg.params.subscription);
      const handler = this.subscriptions.get(subId);
      if (handler) {
        handler(msg.params.result);
      } else {
        const list = this.earlyNotifs.get(subId) ?? [];
        list.push(msg.params.result);
        this.earlyNotifs.set(subId, list);
      }
    }
  }
}

export const rpc = new WsRpcClient();

export function newClientMsgId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  return `web-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
}
