import { expect, test } from "bun:test";
import { QueryClient } from "@tanstack/react-query";
import { useAppStore } from "../stores/app";
import { SessionSyncManager } from "./sync";

test("replayed cancellation from a previous turn preserves the next frame's text", () => {
  const sync = new SessionSyncManager(new QueryClient());
  const store = useAppStore.getState();
  const id = "reconnect-delta";
  try {
    store.ensureSession(id);
    store.applySessionState(id, { busy: true, turn_id: "new" });
    sync["watchCaughtUp"] = true;
    sync["deltaQueue"].set(id, { text: "B", reasoning: "" });
    sync["handleWatchNotification"]({
      type: "event", session_id: id, workspace: "", project: "", seq: 3,
      cursor: store.lastGlobalCursor + 1, turn_id: "old", kind: "turn_cancelled", payload: {},
    });
    sync["flushDeltasNow"]();
    expect(useAppStore.getState().sessions[id].streamText).toBe("B");
  } finally {
    sync.stop();
    useAppStore.setState(store, true);
  }
});
