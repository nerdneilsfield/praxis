import { expect, test } from "bun:test";
import { createStore } from "zustand";
import { sendDraft, type Draft } from "./Composer";
import { RelayRpc } from "./rpc";

test("an unknown send outcome keeps the same operation across reconnect and a busy-state change", async () => {
  const drafts = createStore<Record<string, Draft>>(() => ({ s: { text: "继续" } }));
  const context = { workspace: "/project", sessionId: "s", drafts };
  const frames: string[] = [];
  const first = new AbortController();
  const rpc = new RelayRpc(
    (frame) => frames.push(frame),
    ["read", "message"],
    first.signal,
    () => first.abort(),
  );
  const send = sendDraft({ ...context, rpc, queue: false }, "s");
  first.abort();
  await send;
  expect(drafts.getState().s.text).toBe("继续");

  const second = new AbortController();
  const next = new RelayRpc(
    (frame) => frames.push(frame),
    ["read", "message"],
    second.signal,
    () => second.abort(),
  );
  const retry = sendDraft({ ...context, rpc: next, queue: true }, "s");
  const [original, replay] = frames.map((frame) => JSON.parse(frame));
  expect(original.params.client_msg_id).toBeTruthy();
  expect(replay.method).toBe("turn/start");
  expect(replay.params).toEqual(original.params);
  next.receive(JSON.stringify({ id: replay.id, result: { session_id: "s", duplicate: true } }));
  await retry;
  expect(drafts.getState().s.text).toBe("");
});
