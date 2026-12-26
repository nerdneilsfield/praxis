import type { StoreApi } from "zustand";
import type { AppStore } from "../stores/app";
import type { UploadTable } from "./auth";
import type { WsRpcClient } from "./client";

/**
 * The connection instance the workbench is bound to right now. Each instance owns its
 * client, store, query cache, subscriptions, uploads and storage. `generation` changes on
 * every activation, so the workbench remounts and rebinds when the user switches hosts.
 */
export interface ActiveConnection {
  readonly key: string;
  isPresented?(): boolean;
  readonly generation: number;
  readonly client: WsRpcClient;
  readonly store: StoreApi<AppStore>;
  readonly uploads: UploadTable;
  ackForumPost(postId: string, replyCount: number, createdAt?: number): void;
}

let active: ActiveConnection | null = null;
const listeners = new Set<() => void>();

export function getActiveConnection(): ActiveConnection | null {
  return active;
}

export function setActiveConnection(next: ActiveConnection | null): void {
  if (active === next) return;
  active = next;
  for (const listener of listeners) listener();
}

export function subscribeActiveConnection(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** True while `conn`, as activated at `generation`, is still the instance in front of the user. */
export function isActiveConnection(conn: ActiveConnection, generation: number): boolean {
  return active === conn && conn.generation === generation && conn.isPresented?.() !== false;
}
