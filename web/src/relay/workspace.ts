import type { RpcSocket } from "../rpc/client";
import { closeConnection, openConnection, prefixedStorage } from "../rpc/connection";
import { AccessDenied, HostAuthenticationError, connect, deviceId, type Host } from "./transport";
import { browserSyncPlatform } from "../rpc/sync";
import { RelayHttp } from "./http";

export function relaySocket(
  host: Host,
  invite: string | undefined,
  denied: (message: string) => void,
  onHttp?: (http: RelayHttp) => void,
): RpcSocket {
  const controller = new AbortController();
  const http = new RelayHttp(close);
  onHttp?.(http);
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
    http.disconnect();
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
        http.receive(frame);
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
  let http: RelayHttp;
  const prefix = `praxis:${host.alias}:`;
  const storage = window.localStorage;
  const frame = window.parent.praxisHostFrame?.(window, host.alias);
  if (!frame) throw new Error("请从主机列表打开工作台。");
  const currentDevice = await deviceId(host);
  const conn = openConnection({
    key: host.alias,
    label: host.name,
    platform: {
      ...browserSyncPlatform,
      isVisible: () => frame.current() && browserSyncPlatform.isVisible(),
    },
    storage: prefixedStorage(storage, prefix),
    socketFactory: () => relaySocket(host, undefined, (message) => {
      closeConnection(host.alias);
      denied(message);
    }, (connection) => { http = connection; }),
  }, frame.directory);
  conn.relayDeviceId = currentDevice;
  conn.present = frame.present;
  conn.isPresented = frame.visible;
  const { client } = conn;
  window.addEventListener("pagehide", event => {
    if (!event.persisted) closeConnection(host.alias);
  });
  Object.defineProperty(window, "localStorage", { value: {
    getItem: (key: string) => storage.getItem(prefix + key),
    setItem: (key: string, value: string) => storage.setItem(prefix + key, value),
    removeItem: (key: string) => storage.removeItem(prefix + key),
  }});
  navigator.serviceWorker.addEventListener("message", async ({ data, ports }) => {
    const [port] = ports;
    try {
      // An active worker can outlive a page upgrade and never answer ready.
      if ("body" in data) throw new Error("中继已更新，请关闭所有中继标签页后重新打开。");
      await client.ensureConnected();
      http.start(data, port, (frame) => client.sendHttp(frame));
    } catch (error) {
      port.postMessage({ error: String(error) });
      port.close();
    }
  });
  await navigator.serviceWorker.register("/relay-worker.js", { scope: "/" });
  await navigator.serviceWorker.ready;
  await new Promise<void>((resolve) => {
    navigator.serviceWorker.controller ? resolve() :
      navigator.serviceWorker.addEventListener("controllerchange", () => resolve(), { once: true });
  });
  await client.ensureConnected();
}
