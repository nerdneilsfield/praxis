import { expect, spyOn, test } from "bun:test";
import { activateConnection, closeConnection, openConnection, rpc } from "../../rpc/connection";
import { memoryStorage } from "../../stores/app";
import { RpcError } from "../../rpc/client";
import { acpQueuedSteer, compactSendWarning, resolveSendMode, sendComposerMessage } from "./Composer";
import { acpCommandPrompt, acpSlashCommands, executeSlashOrBang, slashMatchesForToken } from "./slashCommands";

test("an uncertain send on one host is not answered by the same session on another host", async () => {
  const call = spyOn(rpc, "call").mockRejectedValue(new Error("WebSocket closed (code=1006)"));
  const params = { session_id: "same-id", text: "hello" };
  const send = () => sendComposerMessage("inbox/queue", params);
  try {
    openConnection({ key: "send-a", storage: memoryStorage() });
    await expect(send()).rejects.toThrow("WebSocket closed");
    openConnection({ key: "send-b", storage: memoryStorage() });
    await expect(send()).rejects.toThrow("WebSocket closed");
    // Back on the first host the same text is still the same uncertain message.
    activateConnection("send-a");
    await expect(send()).rejects.toThrow("WebSocket closed");
    const ids = call.mock.calls.map(([, p]) => p.client_msg_id);
    expect(ids[1]).not.toBe(ids[0]);
    expect(ids[2]).toBe(ids[0]);
  } finally {
    call.mockRestore();
    closeConnection("send-a");
    closeConnection("send-b");
  }
});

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

test("ACP commands preserve arguments, respect host aliases and disappear on replacement", () => {
  const commands = acpSlashCommands([
    { name: "review", description: "Review", hint: "<path>" },
    { name: "help", description: "Remote help" },
    { name: "resume", description: "Remote resume" },
  ]);
  expect(commands.direct.map((c) => c.usage)).toEqual(["/review <path>"]);
  expect(commands.explicit.map((c) => c.name)).toContain("/acp /help");
  expect(acpCommandPrompt("/help", commands)).toBeNull();
  expect(acpCommandPrompt("/acp /help Foo\nBar", commands)).toBe("/help Foo\nBar");
  expect(acpCommandPrompt("/review A  B\nC", commands)).toBe("/review A  B\nC");
  expect(acpCommandPrompt("/review", acpSlashCommands([]))).toBeNull();
});

test("compact sends instructions separately without draft images", async () => {
  const call = spyOn(rpc, "call").mockResolvedValue({ seq: 1 });
  try {
    await executeSlashOrBang("/compact Keep API\n保留接口", {
      sessionId: "compact", workspace: ".", busy: false, turnId: null, isAcp: true,
      images: [{ mime: "image/png", data: "AA==" }],
      onStartBtw: () => {}, onRefreshSession: () => {},
    });
    expect(call.mock.calls[0][0]).toBe("turn/start");
    expect(call.mock.calls[0][1]).toMatchObject({ turn: { compact: { instructions: "Keep API\n保留接口" } } });
    expect(call.mock.calls[0][1]).not.toHaveProperty("images");
  } finally {
    call.mockRestore();
  }
});


test("Enter on a host alias cannot complete a longer ACP command", () => {
  const { menu, explicit } = acpSlashCommands([{ name: "resumeTask", description: "Resume task" }]);
  expect(slashMatchesForToken(menu, "/resume")).toEqual([]);
  expect(slashMatchesForToken(explicit, "/acp /resume")[0].name).toBe("/acp /resumeTask");
});

test("compact stays separate while ordinary ACP messages can queue intact", () => {
  const commands = acpSlashCommands([{ name: "review", description: "Review" }]);
  const compact = acpCommandPrompt("/acp /compact Keep IDs", commands)!;
  expect(compactSendWarning(compact, "auto", false, true)).toContain("图片");
  expect(compactSendWarning("/compact\nKeep IDs", "auto", true, false)).toContain("回合");
  expect(compactSendWarning("/compact", "queue", false, false)).toBeDefined();
  expect(compactSendWarning("/compact", "auto", false, false)).toBeUndefined();
  const message = acpCommandPrompt("  /review Foo\nBar\n", commands)!;
  expect(message).toBe("/review Foo\nBar\n");
  expect(compactSendWarning(message, "auto", true, false)).toBeUndefined();
  expect(resolveSendMode("auto", { busy: true, paused: false })).toBe("queue");
});


test("busy ACP queues host steer text and preserves replacement identity", () => {
  const pending = [{ seq: 7, text: "original" }];
  expect(acpQueuedSteer("/steer Keep API\nCase", pending)?.text).toBe("Keep API\nCase");
  expect(acpQueuedSteer("/steer #7", pending)).toEqual({ replaces: 7, text: "original" });
  expect(acpQueuedSteer("/steer #7 New", pending)).toEqual({ replaces: 7, text: "New" });
  expect(acpQueuedSteer("/steer #8", pending)?.text).toBeUndefined();
  expect(acpQueuedSteer("/acp /steer test", pending)).toBeNull();
  expect(acpQueuedSteer("/steering test", pending)).toBeNull();
});
