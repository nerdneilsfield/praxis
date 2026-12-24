import { expect, test } from "bun:test";
import { WsRpcClient } from "./client";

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
