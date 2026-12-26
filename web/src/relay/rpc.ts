import {
  PRAXIS_PROTOCOL_VERSION,
  RPC_SUBSCRIPTIONS,
  type RpcMethodMap,
  type RpcSubscriptionMap,
} from "../rpc/types.generated";
import { version } from "../../package.json";

type Method =
  | "initialize"
  | "daemon/status"
  | "sessions/list"
  | "session/show"
  | "session/historyPage"
  | "session/pending"
  | "workspace/list"
  | "turn/start"
  | "inbox/queue"
  | "turn/cancel"
  | "decision/answer"
  | "session/blob"
  | "session/uploadStatus"
  | "session/uploadWrite"
  | "workspace/fileReadChunk"
  | "artifacts/read";
type Subscription = "session/subscribe" | "events/watch";
type Listener = (notification: unknown) => void;

export class ProtocolMismatch extends Error {}

// One object per authenticated stream. A lost stream rejects writes as well as reads.
export class RelayRpc {
  private nextId = 1;
  private pending = new Map<number, (value: unknown, error?: Error) => void>();
  private listeners = new Map<string, Listener>();
  private early = new Map<string, unknown[]>();
  private subscribing = 0;

  constructor(
    private send: (json: string) => void,
    readonly permissions: string[],
    readonly signal: AbortSignal,
    private disconnect: (error: Error) => void,
  ) {
    signal.addEventListener(
      "abort",
      () => {
        for (const finish of this.pending.values()) finish(null, new Error("连接已断开"));
        this.listeners.clear();
        this.early.clear();
      },
      { once: true },
    );
  }

  async initialize() {
    const info = await this.call("initialize", { client: { name: "praxis-web", version } });
    if (info.protocol !== PRAXIS_PROTOCOL_VERSION) {
      throw new ProtocolMismatch(
        `协议版本不兼容，网页为 ${PRAXIS_PROTOCOL_VERSION}，主机为 ${info.protocol}。`,
      );
    }
  }

  receive(json: string) {
    if (this.signal.aborted) return;
    const frame = JSON.parse(json);
    if (!frame || typeof frame !== "object" || Array.isArray(frame))
      throw new ProtocolMismatch("主机 RPC 消息格式错误");
    const { id, result, error, params } = frame;
    if (id != null) {
      this.pending.get(Number(id))?.(result, error && new Error(error.message));
    } else if (params?.subscription != null) {
      const key = String(params.subscription);
      const listener = this.listeners.get(key);
      if (listener) listener(params.result);
      else if (this.subscribing) {
        // A batch may contain notifications before the subscribe promise resumes.
        const buffered = this.early.get(key) ?? [];
        buffered.push(params.result);
        this.early.set(key, buffered);
      }
    }
  }

  private request(method: string, params: unknown, timeout = 60_000) {
    return new Promise<unknown>((resolve, reject) => {
      this.signal.throwIfAborted();
      const id = this.nextId++;
      const timer = setTimeout(() => this.disconnect(new Error(`${method} 响应超时`)), timeout);
      this.pending.set(id, (value, error) => {
        clearTimeout(timer);
        this.pending.delete(id);
        if (error) reject(error);
        else resolve(value);
      });
      try {
        this.send(JSON.stringify({ jsonrpc: "2.0", id, method, params }));
      } catch (error) {
        if (error instanceof RangeError) this.pending.get(id)?.(null, error);
        else this.disconnect(error as Error);
      }
    });
  }

  call<M extends Method>(method: M, params: RpcMethodMap[M]["params"], timeout?: number) {
    return this.request(method, params, timeout) as Promise<RpcMethodMap[M]["result"]>;
  }

  async subscribe<S extends Subscription>(
    method: S,
    params: RpcSubscriptionMap[S]["params"],
    listen: (notification: RpcSubscriptionMap[S]["notification"]) => void,
  ) {
    this.subscribing++;
    try {
      const id = await this.request(method, params);
      this.signal.throwIfAborted();
      const key = String(id);
      this.listeners.set(key, listen as Listener);
      for (const item of this.early.get(key) ?? []) (listen as Listener)(item);
      this.early.delete(key);
      return () => {
        if (!this.listeners.delete(key)) return;
        void this.request(RPC_SUBSCRIPTIONS[method].unsubscribe, [id]).catch(() => {});
      };
    } finally {
      this.subscribing--;
      if (!this.subscribing) this.early.clear();
    }
  }
}
