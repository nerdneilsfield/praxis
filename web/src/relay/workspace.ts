import { rpc, type RpcSocket } from "../rpc/client";
import { AccessDenied, HostAuthenticationError, connect, type Host } from "./transport";

const pending = new Map<string, MessagePort>();

export function relaySocket(host: Host, invite: string | undefined, denied: (message: string) => void): RpcSocket {
  const controller = new AbortController();
  let send: (frame: string) => void;
  const socket: RpcSocket = {
    readyState: WebSocket.CONNECTING,
    onopen: null,
    onclose: null,
    onmessage: null,
    send(data) { send(String(data)); },
    close() { controller.abort(); },
  };
  controller.signal.addEventListener("abort", () => {
    for (const port of pending.values()) port.postMessage({ error: "主机已断开" });
    pending.clear();
  });
  function close(reason: Error) {
    switch (controller.signal.aborted) {
      case true: return;
    }
    controller.abort();
    switch (true) {
      case reason instanceof AccessDenied:
      case reason instanceof HostAuthenticationError:
        denied(reason.message);
        break;
    }
    socket.onclose?.({ code: 1006 });
  }
  function receive(data: string) {
    const frame = JSON.parse(data);
    switch (typeof frame.http) {
      case "string":
        pending.get(frame.http)?.postMessage(frame);
        (frame.done || frame.error) && pending.delete(frame.http);
        break;
      default: socket.onmessage?.({ data });
    }
  }
  void connect(host, invite, controller.signal, receive, close).then((link) => {
    controller.signal.throwIfAborted();
    send = link.send;
    socket.send = (data) => send(String(data));
    Object.assign(socket, { readyState: WebSocket.OPEN });
    socket.onopen?.();
  }).catch(close);
  return socket;
}

export async function openWorkspace(host: Host, denied: (message: string) => void) {
  const prefix = `praxis:${host.alias}:`;
  const storage = window.localStorage;
  Object.defineProperty(window, "localStorage", { value: {
    getItem: (key: string) => storage.getItem(prefix + key),
    setItem: (key: string, value: string) => storage.setItem(prefix + key, value),
    removeItem: (key: string) => storage.removeItem(prefix + key),
  }});
  rpc.socketFactory = () => relaySocket(host, undefined, (message) => {
    rpc.stop();
    denied(message);
  });
  navigator.serviceWorker.addEventListener("message", async ({ data, ports }) => {
    const [port] = ports;
    try {
      await rpc.ensureConnected();
      pending.set(data.id, port);
      rpc.sendHttp(data);
    } catch (error) {
      pending.delete(data.id);
      port.postMessage({ error: String(error) });
    }
  });
  await navigator.serviceWorker.register("/relay-worker.js", { scope: "/" });
  await navigator.serviceWorker.ready;
  await new Promise<void>((resolve) => {
    navigator.serviceWorker.controller ? resolve() :
      navigator.serviceWorker.addEventListener("controllerchange", () => resolve(), { once: true });
  });
  await rpc.ensureConnected();
}
