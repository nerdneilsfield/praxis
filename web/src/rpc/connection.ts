import { describePermissions, type ShowPermissions } from "../utils/permissions";
import { createStore } from "zustand/vanilla";
import { createDecisionSpace, checkReply, answerOn } from "./replies";
import { useSyncExternalStore } from "react";
import { QueryClient } from "@tanstack/react-query";
import type { StoreApi } from "zustand";
import {
  createAppStore,
  memoryStorage,
  type AppStore,
  type KeyValueStorage,
} from "../stores/app";
import {
  getActiveConnection,
  setActiveConnection,
  subscribeActiveConnection,
  type ActiveConnection,
} from "./active";
import { UploadTable } from "./auth";
import { WsRpcClient, type ActiveSubscription, type RpcSocket } from "./client";
import { SessionSyncManager, type SyncPlatform } from "./sync";
import type {
  RpcMethodMap,
  RpcMethodName,
  RpcSubscriptionMap,
  RpcSubscriptionName,
} from "./types.generated";

export interface ConnectionOptions {
  /** Locator of the host instance: relay alias, desktop profile id or "local". */
  key: string;
  label?: string;
  socketFactory?: () => RpcSocket;
  /** Namespaced storage for this instance's tabs, pins, tags, history and pinned apps. */
  storage?: KeyValueStorage;
  platform?: SyncPlatform;
}

/** One host the browser talks to. Everything it learns or owns lives on this object. */
export class Connection implements ActiveConnection {
  readonly key: string;
  label: string;
  readonly client = new WsRpcClient();
  readonly decisionSpace = createStore<ReturnType<typeof createDecisionSpace>>(() => createDecisionSpace());
  readonly identityPending = createStore<boolean>(() => false);
  get replies() { return this.decisionSpace.getState().replies; }
  canReply() { return !this.identityPending.getState() && this.client.getState() === "connected"; }
  reconcileReplies() {
    for (const receipt of Object.values(this.replies.getState())) {
      if (receipt.state === "unknown" || receipt.state === "retry" || receipt.state === "editing") void checkReply(this, receipt);
    }
  }
  // Execute inside the owning document so RPC errors and notifications use its realm.
  readonly answer: (params: RpcMethodMap["decision/answer"]["params"], cancelTurn?: string) => Promise<void> =
    (params, cancelTurn) => answerOn(this, params, cancelTurn);
  relayDeviceId?: string;
  instanceKey?: string;
  readonly uploads = new UploadTable();
  readonly storage: KeyValueStorage;
  readonly store: StoreApi<AppStore>;
  readonly queryClient = new QueryClient({
    defaultOptions: {
      queries: { staleTime: 10_000, retry: 1, refetchOnWindowFocus: false },
    },
  });
  readonly sync: SessionSyncManager;
  /** Set on every activation; the workbench remounts when it changes. */
  generation = 0;
  private running = false;
  /** Results that arrived while another instance was in front, delivered on return. */
  parked: Array<(switched: boolean) => void> = [];

  constructor(options: ConnectionOptions) {
    this.key = options.key;
    this.label = options.label ?? options.key;
    this.storage = options.storage ?? memoryStorage();
    if (options.socketFactory) this.client.socketFactory = options.socketFactory;
    this.store = createAppStore({ storage: this.storage, uploads: this.uploads });
    this.decisionSpace.getState().routes.add(this);
    // The tab opens before the directory refetch. Keep the daemon's actual nickname
    // on the originating host, including worktree and ACP creation.
    this.client.onSessionCreated = (created, requested) => {
      const workspace = created.workspace || requested;
      this.queryClient.setQueryData<RpcMethodMap["sessions/list"]["result"]>(
        ["sessions", "with-archived"], (directory) => {
          if (!directory || directory.sessions.some(s => s.session_id === created.session_id)) return directory;
          return {sessions: [...directory.sessions, {
            session_id: created.session_id, name: created.name, backend: created.backend,
            backend_profile: created.backend_profile, workspace, project: requested, title: "",
            state: "idle", last_seq: 0, unread_count: 0, pending: 0, failed: false, children: 0,
            waiting: false, depth: 0, unattended: 0, limited: false,
          }]};
        },
      );
    };
    this.client.onConnected(() => {
      if (this.canReply()) this.reconcileReplies();
    });
    this.sync = new SessionSyncManager({
      client: this.client,
      store: this.store,
      queryClient: this.queryClient,
      platform: options.platform,
      activate: () => this.present(),
    });
  }

  isPresented = (): boolean => getActiveConnection() === this;
  present = () => { activateConnection(this.key); };

  showChat(sessionId: string) {
    this.present();
    if (typeof window !== "undefined" && location.hash.startsWith("#/bots")) location.hash = "";
    this.store.getState().selectSession(sessionId);
  }

  start(): void {
    if (this.running) return;
    this.running = true;
    this.sync.start();
    this.client.start();
  }

  stop(): void {
    if (!this.running) return;
    this.running = false;
    this.sync.stop();
    this.client.stop();
  }

  ackForumPost(postId: string, replyCount: number, createdAt?: number): void {
    this.sync.ackForumPost(postId, replyCount, createdAt);
  }

  /** Close for good: stop, abort pending work and drop the private state of this instance. */
  dispose(): void {
    flushParked(this, true);
    this.stop();
    this.client.dispose();
    this.uploads.abortAll();
    this.queryClient.clear();
    const { drafts } = this.store.getState();
    for (const draft of Object.values(drafts)) {
      for (const image of draft.images) {
        try {
          URL.revokeObjectURL(image.previewUrl);
        } catch {
          // ignore
        }
      }
    }
    this.store.setState({
      sessions: {},
      drafts: {},
      decisions: {},
      pendingComposerAttaches: [],
      lastGlobalCursor: 0,
    });
  }
}

// Hosted workbenches each have their own Worker client and active store. Only
// the explicitly opened connections are shared with their enclosing switcher.
export class ConnectionList {
  private snapshot: readonly Connection[] = [];
  private listeners = new Set<() => void>();
  list = () => this.snapshot;
  subscribe = (fn: () => void) => {
    this.listeners.add(fn);
    return () => { this.listeners.delete(fn); };
  };
  private publish(next: readonly Connection[]) {
    this.snapshot = next;
    for (const fn of this.listeners) fn();
  }
  rename(key: string, label: string) {
    const conn = this.snapshot.find(c => c.key === key);
    if (!conn || conn.label === label) return;
    conn.label = label;
    this.publish([...this.snapshot]);
  }
  add(conn: Connection, identify: boolean) {
    let retry: ReturnType<typeof setTimeout> | undefined;
    const stop = conn.client.onStateChange((state, auth) => {
      clearTimeout(retry);
      if (identify) conn.identityPending.setState(true);
      this.publish(this.snapshot.includes(conn) ? [...this.snapshot] : [...this.snapshot, conn]);
      if (identify && state === "connected") {
        // Only the authenticated daemon can identify two routes as one target.
        let delay = 500;
        const current = () => this.snapshot.includes(conn) && conn.client.getInitInfo() === auth;
        const identifyHost = async () => {
          const result = await conn.client.call("bot/delivery", { op: "identity" }).catch(() => null);
          if (!current()) return;
          const key = (result as { public_key?: string })?.public_key;
          if (typeof key !== "string" || !key) {
            // Keep decisions locked to the previously verified host until reidentified.
            if (conn.instanceKey) {
              retry = setTimeout(identifyHost, delay);
              delay = Math.min(delay * 2, 10000);
              return;
            }
          } else {
            if (conn.instanceKey && conn.instanceKey !== key) {
              conn.stop();
              return;
            }
            const peer = this.snapshot.find(c => c !== conn && c.instanceKey === key);
            if (peer && peer.replies !== conn.replies) {
              const shared = peer.decisionSpace.getState();
              const local = conn.decisionSpace.getState();
              shared.replies.setState({ ...local.replies.getState(), ...shared.replies.getState() });
              shared.drafts.setState({ ...local.drafts.getState(), ...shared.drafts.getState() });
              local.routes.delete(conn);
              shared.routes.add(conn);
              conn.decisionSpace.setState(shared, true);
            }
            conn.instanceKey = key;
          }
          conn.identityPending.setState(false);
          conn.reconcileReplies();
          this.publish([...this.snapshot]);
        };
        void identifyHost();
      }
    });
    return () => {
      clearTimeout(retry);
      stop();
      conn.decisionSpace.getState().routes.delete(conn);
      this.publish(this.snapshot.filter(c => c !== conn));
    };
  }
}

export const workbenchConnections = new ConnectionList();
let directory = workbenchConnections;
export const listConnections = () => directory.list();
export function useConnections() {
  return useSyncExternalStore(directory.subscribe, directory.list);
}

export function showConnectedSession(conn: Connection, sessionId: string): boolean {
  if (!directory.list().includes(conn) || conn.client.getState() !== "connected") return false;
  conn.showChat(sessionId);
  return true;
}

const detach = new Map<Connection, () => void>();
const connections = new Map<string, Connection>();
const recent: Connection[] = [];
let generation = 0;

function activate(conn: Connection): void {
  if (getActiveConnection() === conn) return;
  generation += 1;
  conn.generation = generation;
  const index = recent.indexOf(conn);
  if (index >= 0) recent.splice(index, 1);
  recent.push(conn);
  setActiveConnection(conn);
  flushParked(conn, false);
}

function flushParked(conn: Connection, switched: boolean): void {
  for (const deliver of conn.parked.splice(0)) deliver(switched);
}

/** Opens the instance for `key`, or brings the already open one to the front. */
export function openConnection(options: ConnectionOptions, shared?: ConnectionList): Connection {
  const existing = connections.get(options.key);
  if (existing) {
    activate(existing);
    return existing;
  }
  if (shared) directory = shared;
  const conn = new Connection(options);
  connections.set(conn.key, conn);
  detach.set(conn, directory.add(conn, Boolean(shared)));
  activate(conn);
  return conn;
}

export function activateConnection(key: string): Connection {
  const conn = connections.get(key);
  if (!conn) throw new Error(`Unknown connection: ${key}`);
  activate(conn);
  return conn;
}

/** Closes one instance; the other open instances keep their sockets, timers and state. */
export function closeConnection(key: string): void {
  const conn = connections.get(key);
  if (!conn) return;
  connections.delete(key);
  detach.get(conn)?.();
  detach.delete(conn);
  const index = recent.indexOf(conn);
  if (index >= 0) recent.splice(index, 1);
  conn.dispose();
  if (getActiveConnection() !== conn) return;
  const next = recent[recent.length - 1];
  if (next) activate(next);
  else setActiveConnection(null);
}

export function useActiveConnection(): Connection | null {
  return useSyncExternalStore(subscribeActiveConnection, getActiveConnection) as Connection | null;
}

export function useConnection(): Connection {
  const conn = useActiveConnection();
  if (!conn) throw new Error("No connection is open for this workbench");
  return conn;
}

export function browserStorage(): KeyValueStorage {
  try {
    return window.localStorage;
  } catch {
    return memoryStorage();
  }
}

export function prefixedStorage(base: KeyValueStorage, prefix: string): KeyValueStorage {
  return {
    getItem: (key) => base.getItem(prefix + key),
    setItem: (key, value) => base.setItem(prefix + key, value),
    removeItem: (key) => base.removeItem(prefix + key),
  };
}

export class ConnectionSwitchedError extends Error {
  constructor(readonly key: string) {
    super(`Connection ${key} was closed before its result arrived`);
    this.name = "ConnectionSwitchedError";
  }
}

/**
 * A result belongs to the instance that took the request. It is delivered at once while
 * that instance is in front, held until the user returns to it, and rejected only when the
 * instance is closed first. Nothing is ever applied to the host in front.
 */
function deliver<T>(
  conn: Connection,
  outcome: { ok: true; value: T } | { ok: false; error: unknown },
): Promise<T> {
  if (getActiveConnection() === conn) {
    return outcome.ok ? Promise.resolve(outcome.value) : Promise.reject(outcome.error);
  }
  if (connections.get(conn.key) !== conn) return Promise.reject(new ConnectionSwitchedError(conn.key));
  return new Promise<T>((resolve, reject) => {
    conn.parked.push((switched) => {
      if (switched) reject(new ConnectionSwitchedError(conn.key));
      else if (outcome.ok) resolve(outcome.value);
      else reject(outcome.error);
    });
  });
}

function active(): Connection {
  const conn = getActiveConnection() as Connection | null;
  if (!conn) throw new Error("No connection is open for this workbench");
  return conn;
}

/**
 * RPC of the instance in front of the user. A call is sent on the instance that is active
 * when it starts; its result is delivered to that instance (see `deliver`).
 */
export const rpc = {
  async call<M extends RpcMethodName>(
    method: M,
    params?: RpcMethodMap[M]["params"],
    options?: { timeoutMs?: number },
  ): Promise<RpcMethodMap[M]["result"]> {
    const conn = active();
    return deliver(
      conn,
      await conn.client.call(method, params, options).then(
        (value) => ({ ok: true as const, value }),
        (error: unknown) => ({ ok: false as const, error }),
      ),
    );
  },
  async subscribe<S extends RpcSubscriptionName>(
    method: S,
    params: RpcSubscriptionMap[S]["params"],
    onNotification: (payload: RpcSubscriptionMap[S]["notification"]) => void,
  ): Promise<ActiveSubscription> {
    const conn = active();
    const sub = await conn.client.subscribe(method, params, (payload) => {
      if (getActiveConnection() === conn) onNotification(payload);
    });
    return { id: sub.id, unsubscribe: () => sub.unsubscribe() };
  },
};

export async function renameSession(sessionId: string, name: string) {
  const client = active().queryClient;
  const result = await rpc.call("session/name", { session_id: sessionId, name });
  await client.cancelQueries({ queryKey: ["sessions"] });
  client.setQueriesData<RpcMethodMap["sessions/list"]["result"]>({ queryKey: ["sessions"] }, list => list && ({
    ...list, sessions: list.sessions.map(s => s.session_id === sessionId
      ? { ...s, name: result.name, manual_name: true } : s),
  }));
  void client.invalidateQueries({ queryKey: ["sessions"] });
  void client.invalidateQueries({ queryKey: ["session-show", sessionId] });
}

export async function applySessionPermissions(params: RpcMethodMap["control/apply"]["params"]) {
  const client = active().queryClient;
  try {
    await rpc.call("control/apply", params);
  } catch (error) {
    throw new Error(`切换权限失败，${error instanceof Error ? error.message : String(error)}`);
  }
  const key = ["session-show", params.session_id];
  await client.cancelQueries({ queryKey: key });
  try {
    const show = await rpc.call("session/show", { session_id: params.session_id }) as { permissions?: ShowPermissions };
    client.setQueryData(key, show);
    return `当前权限 · ${describePermissions(show.permissions)}`;
  } catch (error) {
    throw new Error(`权限设置已提交，读取生效配置失败，${error instanceof Error ? error.message : String(error)}`);
  }
}

/** A toolbar action and a slash command must refresh the same host, including inactive views. */
export async function setWorkspaceTrust(set: boolean, workspace?: string) {
  const client = active().queryClient;
  if (workspace === undefined) {
    const result = await rpc.call("workspace/trustDefault", { set });
    client.setQueryData(["trust-default"], result);
  } else {
    const result = await rpc.call("workspace/trust", { workspace, set });
    client.setQueryData(["trust", workspace], result);
  }
  for (const key of ["trust", "workspaces", "session-show"]) {
    void client.invalidateQueries({ queryKey: [key] });
  }
}
