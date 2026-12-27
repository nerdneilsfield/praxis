import { expect, test } from "bun:test";
import { QueryClient } from "@tanstack/react-query";
import { createAppStore, memoryStorage } from "../stores/app";
import { UploadTable } from "./auth";
import { WsRpcClient } from "./client";
import { SessionSyncManager } from "./sync";

test("replayed cancellation from a previous turn preserves the next frame's text", () => {
  const store = createAppStore({ storage: memoryStorage(), uploads: new UploadTable() });
  const sync = new SessionSyncManager({
    client: new WsRpcClient(),
    store,
    queryClient: new QueryClient(),
  });
  const state = store.getState();
  const id = "reconnect-delta";
  try {
    state.ensureSession(id);
    state.applySessionState(id, { busy: true, turn_id: "new" });
    sync["watchCaughtUp"] = true;
    sync["deltaQueue"].set(id, { text: "B", reasoning: "" });
    sync["handleWatchNotification"]({
      type: "event", session_id: id, workspace: "", project: "", seq: 3,
      cursor: state.lastGlobalCursor + 1, turn_id: "old", kind: "turn_cancelled", payload: {},
    });
    sync["flushDeltasNow"]();
    expect(store.getState().sessions[id].streamText).toBe("B");
  } finally {
    sync.stop();
  }
});

test("late pending reads cannot undo pause or replace another session's inbox", async () => {
  const store = createAppStore({ storage: memoryStorage(), uploads: new UploadTable() });
  const sync = new SessionSyncManager({ client: new WsRpcClient(), store, queryClient: new QueryClient() });
  const old = { session_id: "first", pending: [], paused: false };
  let resolveOld!: (res: typeof old) => void;
  const pending = sync.refreshPending("first", new Promise((resolve) => { resolveOld = resolve; }));
  await sync.refreshPending("first", Promise.resolve({ ...old, paused: true }));
  await sync.refreshPending("second", Promise.resolve({ ...old, session_id: "second" }));
  resolveOld(old);
  await pending;
  expect(store.getState().sessions.first.paused).toBe(true);
  expect(store.getState().sessions.second.paused).toBe(false);
});
