import { expect, spyOn, test } from "bun:test";
import { rpc, RpcError } from "../../rpc/client";
import { resolveSendMode, sendComposerMessage } from "./Composer";

test("default sends respect a paused queue and explicit actions keep their mode", () => {
  const live = { busy: false, paused: true };
  expect(resolveSendMode("auto", live)).toBe("queue");
  expect(resolveSendMode("auto", { busy: false, paused: false })).toBe("start");
  expect(resolveSendMode("auto", { busy: true, paused: false })).toBe("queue");
  for (const mode of ["queue", "steer", "redirect"] as const) {
    expect(resolveSendMode(mode, live)).toBe(mode);
  }
});

test("uncertain composer sends reuse the ID until acknowledged", async () => {
  const call = spyOn(rpc, "call").mockResolvedValue({ seq: 1 });
  const params = { session_id: "retry", text: "hello" };
  const send = () => sendComposerMessage("inbox/queue", params);
  try {
    call.mockRejectedValueOnce(new Error("WebSocket closed (code=1006)"));
    await expect(send()).rejects.toThrow("WebSocket closed");
    await sendComposerMessage("inbox/queue", { ...params, session_id: "other" });
    await sendComposerMessage("inbox/steer", params);
    call.mockRejectedValueOnce(new Error("RPC timeout (30000ms): inbox/queue"));
    await expect(send()).rejects.toThrow("RPC timeout");
    call.mockRejectedValueOnce(new RpcError("still in progress", -32000, "busy"));
    await expect(send()).rejects.toThrow("still in progress");
    await send();
    await send();
    const ids = call.mock.calls.map(([, p]) => p.client_msg_id);
    expect(ids[0]).toBeTruthy();
    expect(ids.slice(3, 6)).toEqual([ids[0], ids[0], ids[0]]);
    expect(new Set([ids[0], ids[1], ids[2], ids[6]]).size).toBe(4);
  } finally {
    call.mockRestore();
  }
});

test("editing a timed-out message starts a new send", async () => {
  const call = spyOn(rpc, "call").mockResolvedValue({ seq: 1 });
  const edit = { session_id: "edit", text: "first", replaces: 7, preserve_paused: true };
  try {
    call.mockRejectedValueOnce(new Error("RPC timeout"));
    await expect(sendComposerMessage("inbox/queue", edit)).rejects.toThrow("RPC timeout");
    await sendComposerMessage("inbox/queue", { ...edit, text: "second" });
    const [first, second] = call.mock.calls.map(([, p]) => p.client_msg_id);
    expect(second).not.toBe(first);
  } finally {
    call.mockRestore();
  }
});
