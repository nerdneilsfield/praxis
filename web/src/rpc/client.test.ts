import { expect, test } from "bun:test";
import { WsRpcClient } from "./client";
import { PRAXIS_PROTOCOL_VERSION } from "./types.generated";

test("late stream frames during unsubscribe are discarded, early frames are delivered", async () => {
  const client = new WsRpcClient();
  const received: unknown[] = [];
  const frame = (id: string, result: string) => client["handleMessage"](JSON.stringify({
    method: "session/notification", params: { subscription: id, result },
  }));
  const unsubscribed = Promise.withResolvers<void>();
  Object.assign(client, {
    ws: { readyState: WebSocket.OPEN },
    ensureConnected: async () => ({}),
    rawCall: async (method: string) => {
      if (method === "session/unsubscribe") return unsubscribed.promise;
      frame("a", "early");
      return "a";
    },
  });
  const sub = await client.subscribe("session/subscribe", { session_id: "test", after: 0 }, (v) => received.push(v));
  const stopping = sub.unsubscribe();
  frame("a", "late");
  unsubscribed.resolve();
  await stopping;
  expect(received).toEqual(["early"]);
  expect(client["earlyNotifs"].size).toBe(0);
  expect(client["subscriptions"].size).toBe(0);
});

test("a dropped socket cannot deliver frames or unsubscribe a reused ID after reconnect", async () => {
  const original = globalThis.WebSocket;
  class Socket {
    static OPEN = 1;
    readyState = 1;
    onmessage!: (event: { data: string }) => void;
    onopen!: () => void;
    close() { this.readyState = 3; }
    send(raw: string) {
      const { id, method } = JSON.parse(raw);
      const result = method === "initialize" ? { protocol: PRAXIS_PROTOCOL_VERSION } : "same-id";
      this.onmessage({ data: JSON.stringify({ id, result }) });
    }
    notify(result: string) {
      this.onmessage({ data: JSON.stringify({
        method: "session/notification", params: { subscription: "same-id", result },
      }) });
    }
  }
  const a = new WsRpcClient();
  const b = new WsRpcClient();
  const received: unknown[] = [];
  const listener = (value: unknown) => received.push(value);
  async function attach(client: WsRpcClient, session_id: string) {
    Object.assign(client, { wsUrl: () => "ws://isolated.invalid" });
    const ready = client.ensureConnected();
    const socket = client["ws"] as unknown as Socket;
    socket.onopen();
    await ready;
    const sub = await client.subscribe("session/subscribe", { session_id, after: 0 }, listener);
    return { socket, sub };
  }
  try {
    globalThis.WebSocket = Socket as unknown as typeof WebSocket;
    const old = await attach(a, "old");
    const peer = await attach(b, "peer");
    a["teardownSocket"](new Error("probe timeout"));
    a["setState"]("reconnecting", null);
    old.socket.notify("stale buffered");
    const current = await attach(a, "new");
    old.socket.notify("stale live");
    await old.sub.unsubscribe();
    peer.socket.notify("peer");
    current.socket.notify("new");
    expect(received).toEqual(["peer", "new"]);
  } finally {
    a.stop();
    b.stop();
    globalThis.WebSocket = original;
  }
});

test("disconnect between subscribe reply and handler registration leaves no stale handler", async () => {
  const client = new WsRpcClient();
  const reply = Promise.withResolvers<string>();
  const sent = Promise.withResolvers<void>();
  Object.assign(client, {
    ws: { readyState: WebSocket.CLOSED },
    ensureConnected: async () => ({}),
    rawCall: () => {
      sent.resolve();
      return reply.promise;
    },
  });
  const pending = client.subscribe("session/subscribe", { session_id: "old", after: 0 }, () => {});
  await sent.promise;
  reply.resolve("old-id");
  client.stop();
  await expect(pending).rejects.toThrow("WebSocket changed during subscription");
  expect(client["subscriptions"].size).toBe(0);
});
