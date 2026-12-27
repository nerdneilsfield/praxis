import { expect, test } from "bun:test";
import { controlWorkspace, relaySocket } from "./workspace";
import { createHost } from "./transport";

test("closing a relay socket notifies the RPC client exactly once", async () => {
  // An invalid pin fails locally before any network access.
  const host = await createHost({
    v: 2,
    name: "test",
    route: "test",
    invite: "unused",
    relay: "https://relay.invalid",
    key: Buffer.alloc(64).toString("base64url"),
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

test("a bypassed worker can be cancelled while waiting for a controlling client", async () => {
  const controller = new AbortController();
  const worker = Object.assign(new EventTarget(), {
    register: async () => {},
    ready: Promise.resolve(),
    controller: null,
  });
  const pending = controlWorkspace(worker as unknown as ServiceWorkerContainer, controller.signal);
  await Bun.sleep(1);
  controller.abort(new Error("leaving workspace"));
  await expect(pending).rejects.toThrow("leaving workspace");
});
