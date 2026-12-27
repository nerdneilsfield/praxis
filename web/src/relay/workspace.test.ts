import { expect, test } from "bun:test";
import { relaySocket } from "./workspace";
import { createHost } from "./transport";

test("closing a relay socket notifies the RPC client exactly once", async () => {
  // An invalid pin fails locally before any network access.
  const host = await createHost({
    v: 2, name: "test", route: "test", invite: "unused",
    relay: "https://relay.invalid", key: Buffer.alloc(64).toString("base64url"),
  });
  host.key = "";
  const socket = relaySocket(host, undefined, () => {});
  const closed: number[] = [];
  socket.onclose = ({ code }) => closed.push(code);
  socket.close();
  socket.close();
  await Promise.resolve();
  expect(socket.readyState).toBe(WebSocket.CLOSED);
  expect(closed).toEqual([1000]);
});
