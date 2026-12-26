import { base64ToBytes } from "../utils/base64";
import { frame, messageWriter, readMessage, recordReader } from "./channel";
import { createNoiseInitiator } from "./noise";

export class AccessDenied extends Error {}

export interface Offer {
  v: 1;
  route: string;
  key: string;
  invite: string;
  name: string;
}

export interface Host {
  alias: string;
  route: string;
  key: string;
  name: string;
  device: CryptoKeyPair;
}

function base64url(bytes: Uint8Array) {
  return btoa(String.fromCharCode(...bytes))
    .replaceAll("+", "-")
    .replaceAll("/", "_")
    .replace(/=+$/, "");
}

function hostKey(key: string) {
  const raw = base64ToBytes(key.replaceAll("-", "+").replaceAll("_", "/"));
  if (raw.length !== 32 || base64url(raw) !== key) throw new Error("主机公钥无效");
  return raw;
}

export async function createHost({ route, key, name }: Offer): Promise<Host> {
  hostKey(key);
  const device = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, false, [
    "sign",
    "verify",
  ]);
  return { alias: crypto.randomUUID(), route, key, name, device };
}

export async function deviceId(host: Host): Promise<string> {
  const raw = await crypto.subtle.exportKey("raw", host.device.publicKey);
  const hash = await crypto.subtle.digest("SHA-256", raw);
  return Array.from(new Uint8Array(hash, 0, 8), (byte) => byte.toString(16).padStart(2, "0")).join("");
}

function endpoint(base: string | undefined) {
  if (!base) throw new Error("未配置中继地址");
  const url = new URL(base);
  const local = /^(localhost|127\.\d+\.\d+\.\d+|\[::1\])$/.test(url.hostname);
  if (
    (url.protocol !== "https:" && !(url.protocol === "http:" && local)) ||
    url.username ||
    url.password ||
    url.href.includes("?") ||
    url.href.includes("#")
  )
    throw new Error("中继地址无效，请使用 HTTPS 或本机回环地址");
  return url.href.replace(/\/$/, "");
}

export async function connect(
  host: Host,
  invite: string | undefined,
  caller: AbortSignal,
  onMessage: (json: string) => void,
  onClose: (error: Error) => void,
): Promise<{ send: (json: string) => void; permissions: string[] }> {
  caller.throwIfAborted();
  const base = endpoint(import.meta.env.VITE_PRAXIS_RELAY_URL);
  const down = endpoint(import.meta.env.VITE_PRAXIS_RELAY_DOWN_URL || base);
  const controller = new AbortController();
  const signal = controller.signal;
  caller.addEventListener("abort", () => controller.abort(caller.reason), { once: true, signal });
  const options = {
    signal,
    redirect: "error",
    credentials: "omit",
    referrerPolicy: "no-referrer",
    cache: "no-store",
  } as const;
  let connected = false;
  let reader: ReadableStreamDefaultReader<Uint8Array> | undefined;
  let ping: ReturnType<typeof setInterval> | undefined;
  let timer: ReturnType<typeof setTimeout>;

  function close(error: Error) {
    if (signal.aborted) return;
    controller.abort(error);
    if (connected) onClose(error);
  }
  function deadline(ms: number) {
    clearTimeout(timer);
    timer = setTimeout(() => close(new Error("中继连接超时")), ms);
  }
  signal.addEventListener(
    "abort",
    () => {
      clearTimeout(timer);
      clearInterval(ping);
      void reader?.cancel().catch(() => {});
    },
    { once: true },
  );

  try {
    deadline(30_000);
    const open = await fetch(`${base}/v1/open`, {
      ...options,
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ route: host.route }),
    });
    if (!open.ok) throw new Error(`无法连接主机（HTTP ${open.status}）`);
    const { id, ticket } = await open.json();
    if (typeof id !== "string" || !id || typeof ticket !== "string" || !ticket) {
      throw new Error("中继响应无效");
    }
    const auth = { Authorization: `Bearer ${ticket}` };
    let sequence = 0;
    async function post(body: Uint8Array<ArrayBuffer>) {
      const timer = setTimeout(() => close(new Error("中继发送超时")), 30_000);
      const response = await fetch(`${base}/v1/up`, {
        ...options,
        method: "POST",
        headers: { ...auth, "Content-Type": "application/octet-stream", "X-Sequence": String(sequence++) },
        body,
      }).finally(() => clearTimeout(timer));
      if (response.status !== 204) throw new Error(`中继发送失败（HTTP ${response.status}）`);
    }

    const noise = createNoiseInitiator({
      remoteStatic: hostKey(host.key),
      prologue: new TextEncoder().encode(`praxis-relay/1/${host.route}/${id}`),
    });
    const first = frame(noise.writeMessage(new Uint8Array()));
    const [stream] = await Promise.all([
      fetch(`${down}/v1/down`, { ...options, headers: auth }),
      post(first),
    ]);
    if (!stream.ok || !stream.body) throw new Error(`中继接收失败（HTTP ${stream.status}）`);
    reader = stream.body.getReader();
    const readRecord = recordReader(reader);
    if (noise.readMessage(await readRecord()).length) throw new Error("主机握手响应无效");
    const hash = new Uint8Array(noise.handshakeHash());
    const keys = noise.split();
    signal.addEventListener(
      "abort",
      () => {
        keys.send.clear();
        keys.receive.clear();
      },
      { once: true },
    );
    const send = messageWriter(keys.send, post, close, signal);
    const key = await crypto.subtle.exportKey("raw", host.device.publicKey);
    const signature = await crypto.subtle.sign(
      { name: "ECDSA", hash: "SHA-256" },
      host.device.privateKey,
      hash,
    );
    send(
      JSON.stringify({
        key: base64url(new Uint8Array(key)),
        signature: base64url(new Uint8Array(signature)),
        invite,
      }),
    );

    // Keep the peer's download alive even while waiting for local approval.
    ping = setInterval(() => {
      try {
        send("");
      } catch (error) {
        close(error as Error);
      }
    }, 30_000);
    deadline(invite === undefined ? 30_000 : 180_000);
    let result;
    for (;;) {
      const reply = await readMessage(keys.receive, readRecord);
      if (!reply) continue;
      result = JSON.parse(reply);
      if (invite && typeof result.confirm === "string") {
        send(result.confirm);
        continue;
      }
      break;
    }
    if (typeof result.error === "string") throw new AccessDenied(result.error);
    if (
      !Array.isArray(result.permissions) ||
      !result.permissions.every((p: unknown) => typeof p === "string")
    ) {
      throw new Error("主机授权响应无效");
    }
    signal.throwIfAborted();
    connected = true;
    async function receive() {
      for (;;) {
        deadline(90_000);
        const message = await readMessage(keys.receive, readRecord);
        signal.throwIfAborted();
        if (message) onMessage(message);
      }
    }
    void receive().catch(close);
    return { send, permissions: result.permissions };
  } catch (error) {
    close(error as Error);
    throw signal.reason;
  }
}
