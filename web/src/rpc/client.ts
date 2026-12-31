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

const DEFAULT_RPC_TIMEOUT_MS = 60_000;
const CONNECT_TIMEOUT_MS = 10_000;
const AUTH_PROBE_TIMEOUT_MS = 3_500;
const LIVENESS_PROBE_TIMEOUT_MS = 4_000;
const STALE_CONNECTING_MS = 5_000;
// Relay enforces separate 30s budgets for opening the channel and proving ownership.
const RELAY_CONNECT_TIMEOUT_MS = 60_000 + CONNECT_TIMEOUT_MS;

export type RpcSocket = Pick<WebSocket, "readyState" | "close" | "send"> & {
  onopen: (() => void) | null;
  onmessage: ((event: { data: string }) => void) | null;
  onclose: ((event: { code: number }) => void) | null;
};

export class WsRpcClient {
  onSessionCreated?: (session: RpcMethodMap["session/create"]["result"], workspace: string) => void;
  private ws: WebSocket | RpcSocket | null = null;
  socketFactory?: () => RpcSocket;
  private wsCreatedAt = 0;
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
  private rejectConnect: ((err: Error) => void) | null = null;
  private authProbeAbort: AbortController | null = null;
  private probeInFlight = false;
  private readonly resumeEvents = new AbortController();

  constructor() {
    if (typeof window !== "undefined") {
      const { signal } = this.resumeEvents;
      window.addEventListener("online", () => {
        this.handleResume();
      }, { signal });
      document.addEventListener("visibilitychange", () => {
        if (document.visibilityState === "visible") {
          this.handleResume();
        }
      }, { signal });
      window.addEventListener("pageshow", (ev) => {
        if (ev.persisted || document.visibilityState === "visible") {
          this.handleResume();
        }
      }, { signal });
    }
  }

  /** Stop the client for good: the instance is being closed, not merely paused. */
  dispose(): void {
    this.stop();
    this.resumeEvents.abort();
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
      void this.connect().catch(() => {});
    }
  }

  stop(): void {
    this.shouldRun = false;
    this.abortAuthProbe();
    if (this.reconnectTimer) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    this.teardownSocket(new Error("RPC client stopped"));
    this.setState("disconnected", null);
  }

  sendHttp(request: unknown) {
    this.ws!.send(JSON.stringify({ http: request }));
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
    options?: { timeoutMs?: number },
  ): Promise<RpcMethodMap[M]["result"]> {
    await this.ensureConnected();
    const result = await this.rawCall(method, params, options?.timeoutMs) as RpcMethodMap[M]["result"];
    if (method === "session/create") {
      this.onSessionCreated?.(result as RpcMethodMap["session/create"]["result"],
        (params as RpcMethodMap["session/create"]["params"]).workspace);
    }
    return result;
  }

  async subscribe<S extends RpcSubscriptionName>(
    method: S,
    params: RpcSubscriptionMap[S]["params"],
    onNotification: (payload: RpcSubscriptionMap[S]["notification"]) => void,
  ): Promise<ActiveSubscription> {
    await this.ensureConnected();
    // Subscription IDs are scoped to the socket that issued them.
    const ws = this.ws;
    const subIdRaw = await this.rawCall(method, params, 30_000);
    if (this.ws !== ws) throw new Error("WebSocket changed during subscription");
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
        if (this.ws !== ws || this.subscriptions.get(subId) !== handler) return;
        // Frames already in flight belong to this subscription, not a new one.
        const discard = () => {};
        this.subscriptions.set(subId, discard);
        this.earlyNotifs.delete(subId);
        if (this.ws && this.ws.readyState === WebSocket.OPEN) {
          try {
            await this.rawCall(unsubMethod, [subIdRaw]);
          } catch {
            // Connection may already have closed; Daemon cleans up automatically.
          }
        }
        if (this.subscriptions.get(subId) === discard) this.subscriptions.delete(subId);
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

  private abortAuthProbe(): void {
    if (this.authProbeAbort) {
      const ac = this.authProbeAbort;
      this.authProbeAbort = null;
      ac.abort();
    }
  }

  private handleResume(): void {
    if (!this.shouldRun) return;
    if (this.state === "connected" && this.ws && this.ws.readyState === WebSocket.OPEN) {
      void this.probeAlive();
      return;
    }
    if (this.state === "connecting" || this.state === "reconnecting") {
      if (
        this.ws &&
        this.ws.readyState === WebSocket.CONNECTING &&
        Date.now() - this.wsCreatedAt > (this.socketFactory ? RELAY_CONNECT_TIMEOUT_MS : STALE_CONNECTING_MS)
      ) {
        this.abortAuthProbe();
        this.teardownSocket(new Error("WebSocket CONNECTING stalled on resume"));
        this.setState("reconnecting", null);
        this.scheduleReconnect(0);
        return;
      }
      if (!this.ws) {
        this.abortAuthProbe();
        this.scheduleReconnect(100);
      }
      return;
    }
    if (this.state === "disconnected") {
      this.abortAuthProbe();
      this.scheduleReconnect(0);
    }
  }

  private async probeAlive(): Promise<void> {
    if (this.probeInFlight) return;
    const ws = this.ws;
    if (!this.shouldRun || this.state !== "connected" || !ws || ws.readyState !== WebSocket.OPEN) {
      return;
    }
    this.probeInFlight = true;
    try {
      await this.rawCall("daemon/status", {}, this.socketFactory ? CONNECT_TIMEOUT_MS : LIVENESS_PROBE_TIMEOUT_MS);
    } catch (err) {
      if (this.shouldRun && this.ws === ws) {
        this.teardownSocket(err instanceof Error ? err : new Error(String(err)));
        this.setState("reconnecting", null);
        this.scheduleReconnect(0);
      }
    } finally {
      this.probeInFlight = false;
    }
  }

  private scheduleWithBackoff(): void {
    if (!this.shouldRun) return;
    const baseDelay = Math.min(10_000, 500 * Math.pow(1.6, this.reconnectAttempt));
    const jitteredDelay = Math.round(baseDelay * (0.8 + Math.random() * 0.4));
    this.reconnectAttempt += 1;
    this.scheduleReconnect(jitteredDelay);
  }

  private probeAuthAndScheduleReconnect(): void {
    this.abortAuthProbe();
    const ac = new AbortController();
    this.authProbeAbort = ac;
    const timer = setTimeout(() => ac.abort(), AUTH_PROBE_TIMEOUT_MS);
    void fetch("/api/auth/status", {
      credentials: "same-origin",
      signal: ac.signal,
    })
      .then((r) => (r.ok ? r.json() : null))
      .then((st: { authenticated?: boolean } | null) => {
        if (this.authProbeAbort !== ac || !this.shouldRun) return;
        if (st && st.authenticated === false) {
          this.shouldRun = false;
          this.setState("disconnected", null);
          for (const l of this.authLostListeners) l();
          return;
        }
        this.scheduleWithBackoff();
      })
      .catch(() => {
        if (this.authProbeAbort !== ac || !this.shouldRun) return;
        this.scheduleWithBackoff();
      })
      .finally(() => {
        clearTimeout(timer);
        if (this.authProbeAbort === ac) {
          this.authProbeAbort = null;
        }
      });
  }

  private connect(): Promise<InitializeResult> {
    if (this.connectPromise) return this.connectPromise;

    this.abortAuthProbe();
    this.setState(this.reconnectAttempt > 0 ? "reconnecting" : "connecting", null);

    const p = new Promise<InitializeResult>((resolve, reject) => {
      const ws = this.socketFactory?.() ?? new WebSocket(this.wsUrl());
      this.ws = ws;
      this.wsCreatedAt = Date.now();
      let settled = false;

      const finishReject = (err: Error) => {
        if (settled) return;
        settled = true;
        clearTimeout(connectTimer);
        if (this.rejectConnect === finishReject) {
          this.rejectConnect = null;
        }
        reject(err);
      };
      this.rejectConnect = finishReject;

      const connectTimer = setTimeout(() => {
        const err = new Error("WebSocket connect handshake timed out");
        if (this.ws === ws) {
          this.teardownSocket(err);
          if (this.shouldRun) {
            this.setState("reconnecting", null);
            this.scheduleWithBackoff();
          } else {
            this.setState("disconnected", null);
          }
        } else {
          finishReject(err);
        }
      }, this.socketFactory ? RELAY_CONNECT_TIMEOUT_MS : CONNECT_TIMEOUT_MS);

      ws.onopen = async () => {
        if (this.ws !== ws) return;
        try {
          const info = (await this.rawCall(
            "initialize",
            { client: { name: "praxis-web", version: "0.5.1" } },
            CONNECT_TIMEOUT_MS,
          )) as InitializeResult;
          if (info.protocol !== PRAXIS_PROTOCOL_VERSION) {
            throw new Error(
              `Protocol version mismatch: daemon=${info.protocol}, client=${PRAXIS_PROTOCOL_VERSION}`,
            );
          }
          if (settled) return;
          settled = true;
          clearTimeout(connectTimer);
          if (this.rejectConnect === finishReject) {
            this.rejectConnect = null;
          }
          this.reconnectAttempt = 0;
          this.setState("connected", info);
          for (const listener of this.reconnectListeners) {
            listener();
          }
          resolve(info);
        } catch (err) {
          const error = err instanceof Error ? err : new Error(String(err));
          finishReject(error);
          try {
            ws.close();
          } catch {
            // ignore
          }
        }
      };

      ws.onmessage = (event: { data: string }) => {
        if (this.ws !== ws) return;
        this.handleMessage(String(event.data));
      };

      ws.onclose = (ev: { code: number }) => {
        const wasCurrent = this.ws === ws;
        if (!wasCurrent) return;
        const err = new Error(`WebSocket closed (code=${ev.code})`);
        this.teardownSocket(err);
        if (this.shouldRun) {
          // Immediately transition away from "connected" before probing auth status.
          this.setState("reconnecting", null);
          this.socketFactory ? this.scheduleWithBackoff() : this.probeAuthAndScheduleReconnect();
        } else {
          this.setState("disconnected", null);
        }
      };
    });

    const connecting = p.finally(() => {
      if (this.connectPromise === connecting) {
        this.connectPromise = null;
      }
    });
    this.connectPromise = connecting;
    return connecting;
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
    this.wsCreatedAt = 0;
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
    this.connectPromise = null;
    const rejectConnect = this.rejectConnect;
    this.rejectConnect = null;
    rejectConnect?.(error);
  }

  private rawCall(
    method: string,
    params?: unknown,
    timeoutMs = DEFAULT_RPC_TIMEOUT_MS,
  ): Promise<unknown> {
    return new Promise((resolve, reject) => {
      if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
        reject(new Error("WebSocket is not connected"));
        return;
      }
      const id = this.nextId++;
      const key = String(id);
      let timer: ReturnType<typeof setTimeout> | null = null;
      const finishResolve = (value: unknown) => {
        if (timer !== null) clearTimeout(timer);
        resolve(value);
      };
      const finishReject = (err: Error) => {
        if (timer !== null) clearTimeout(timer);
        reject(err);
      };
      this.pending.set(key, { resolve: finishResolve, reject: finishReject });
      if (timeoutMs > 0) {
        timer = setTimeout(() => {
          if (!this.pending.delete(key)) return;
          reject(new Error(`RPC timeout (${timeoutMs}ms): ${method}`));
        }, timeoutMs);
      }
      const payload =
        params === undefined
          ? { jsonrpc: "2.0", id, method }
          : { jsonrpc: "2.0", id, method, params };
      try {
        this.ws.send(JSON.stringify(payload));
      } catch (err) {
        this.pending.delete(key);
        finishReject(err instanceof Error ? err : new Error(String(err)));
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

export function newClientMsgId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  return `web-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
}
