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
