import { sha256 } from "@noble/hashes/sha2.js";
import { ml_dsa65 } from "@noble/post-quantum/ml-dsa.js";
import { ml_kem768 } from "@noble/post-quantum/ml-kem.js";
import { concat } from "./noise/symmetric-state";
import { base64ToBytes } from "../utils/base64";
import { frame, messageWriter, readMessage, recordReader } from "./channel";
import { createNoiseInitiator, NoiseProtocolError } from "./noise";

export class AccessDenied extends Error {}
export class HostAuthenticationError extends Error {}

export interface Offer {
  v: 2;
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
  pqRoot: CryptoKey;
}

function base64url(bytes: Uint8Array) {
  return btoa(String.fromCharCode(...bytes))
    .replaceAll("+", "-")
    .replaceAll("/", "_")
    .replace(/=+$/, "");
}

function hostKey(key: string) {
  const raw = base64ToBytes(key.replaceAll("-", "+").replaceAll("_", "/"));
  if (raw.length !== 64 || base64url(raw) !== key) {
    throw new HostAuthenticationError("主机公钥无效，请重新配对。");
  }
  return raw;
}

export async function createHost({ route, key, name }: Offer): Promise<Host> {
  hostKey(key);
  const device = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, false, [
    "sign",
    "verify",
  ]);
  const root = crypto.getRandomValues(new Uint8Array(32));
  const pqRoot = await crypto.subtle.importKey("raw", root, "HKDF", false, ["deriveBits"]);
  root.fill(0);
  return { alias: crypto.randomUUID(), route, key, name, device, pqRoot };
}

const encoder = new TextEncoder();

// Keep the root in IndexedDB as a CryptoKey. Only materialize ML-DSA keys
// when displaying the fingerprint or signing the authenticated transcript.
async function deviceIdentity(host: Host) {
  const ec = await crypto.subtle.exportKey("raw", host.device.publicKey);
  const seed = new Uint8Array(
    await crypto.subtle.deriveBits(
      {
        name: "HKDF",
        hash: "SHA-256",
        salt: new Uint8Array(),
        info: encoder.encode("praxis-relay/2/ml-dsa-65"),
      },
      host.pqRoot,
      256,
    ),
  );
  const { publicKey, secretKey } = ml_dsa65.keygen(seed);
  seed.fill(0);
  return { publicKey: concat(new Uint8Array(ec), publicKey), secretKey };
}

export async function deviceId(host: Host): Promise<string> {
  const { publicKey, secretKey } = await deviceIdentity(host);
  secretKey.fill(0);
  return Array.from(sha256(publicKey).subarray(0, 16), (byte) => byte.toString(16).padStart(2, "0")).join("");
}

async function deviceProof(host: Host, hash: Uint8Array, invite?: string) {
  const { publicKey, secretKey } = await deviceIdentity(host);
  const signed = concat(encoder.encode("praxis-relay/2/device"), hash, publicKey);
  let pqSignature;
  try {
    pqSignature = ml_dsa65.sign(signed, secretKey);
  } finally {
    secretKey.fill(0);
  }
  const ec = await crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" }, host.device.privateKey, signed);
  return JSON.stringify({
    key: base64url(publicKey),
    signature: base64url(concat(new Uint8Array(ec), pqSignature)),
    invite,
  });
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

async function relayEndpoints(signal: AbortSignal) {
  let url = import.meta.env.VITE_PRAXIS_RELAY_URL;
  let down = import.meta.env.VITE_PRAXIS_RELAY_DOWN_URL;
  if (import.meta.env.VITE_PRAXIS_HOSTED) {
    const response = await fetch("/relay-config.json", {
      signal,
      credentials: "omit",
      redirect: "error",
      cache: "no-store",
    });
    if (!response.ok) throw new Error("无法读取中继配置");
    ({ url, down } = await response.json());
  }
  const base = endpoint(url);
  return { base, down: down ? endpoint(down) : base };
}

export async function connect(
  host: Host,
  invite: string | undefined,
  caller: AbortSignal,
  onMessage: (json: string) => void,
  onClose: (error: Error) => void,
): Promise<{ send: (json: string) => void; permissions: string[] }> {
  caller.throwIfAborted();
  const pin = hostKey(host.key);
  if (!host.pqRoot) throw new HostAuthenticationError("设备密钥缺失，请重新配对。");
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
    const { base, down } = await relayEndpoints(signal);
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
      remoteStatic: pin.subarray(0, 32),
      prologue: encoder.encode(`praxis-relay/2/${host.route}/${id}`),
    });
    const kem = ml_kem768.keygen();
    let ciphertext: Uint8Array;
    let readRecord: ReturnType<typeof recordReader>;
    try {
      const first = frame(noise.writeMessage(kem.publicKey));
      const [stream] = await Promise.all([
        fetch(`${down}/v1/down`, { ...options, headers: auth }),
        post(first),
      ]);
      if (!stream.ok || !stream.body) throw new Error(`中继接收失败（HTTP ${stream.status}）`);
      reader = stream.body.getReader();
      readRecord = recordReader(reader);
      const second = await readRecord();
      if (second.length !== 1088 + 48) {
        throw new HostAuthenticationError("主机握手响应无效，请检查主机版本。");
      }
      ciphertext = second.subarray(0, 1088);
      const psk = ml_kem768.decapsulate(ciphertext, kem.secretKey);
      try {
        noise.readMessage(second.subarray(1088), psk);
      } finally {
        psk.fill(0);
      }
    } finally {
      kem.secretKey.fill(0);
    }
    const hash = noise.handshakeHash();
    const keys = noise.split();
    signal.addEventListener(
      "abort",
      () => {
        keys.send.clear();
        keys.receive.clear();
      },
      { once: true },
    );
    const identity = await readRecord();
    signal.throwIfAborted();
    const proof = keys.receive.decryptWithAd(new Uint8Array(), identity);
    const publicKey = proof.subarray(0, 1952);
    const signed = concat(encoder.encode("praxis-relay/2/host"), hash, ciphertext);
    if (
      proof.length !== 1952 + 3309 ||
      !sha256(publicKey).every((byte, i) => byte === pin[32 + i]) ||
      !ml_dsa65.verify(proof.subarray(1952), signed, publicKey)
    ) {
      throw new HostAuthenticationError("主机后量子身份验证失败，请在主机上核对配对信息。");
    }
    const send = messageWriter(keys.send, post, close, signal);
    send(await deviceProof(host, hash, invite));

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
    close(
      error instanceof NoiseProtocolError
        ? new HostAuthenticationError("主机握手验证失败，请在主机上核对配对信息。")
        : (error as Error),
    );
    throw signal.reason;
  }
}
