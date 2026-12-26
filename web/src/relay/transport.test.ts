import { afterEach, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import { createNoiseResponder, generateNoiseKeyPair, type TransportKeys } from "./noise";
import { connect, createHost, deviceId } from "./transport";

const originalFetch = globalThis.fetch;
const base = process.env.VITE_PRAXIS_RELAY_URL;
const down = process.env.VITE_PRAXIS_RELAY_DOWN_URL;
const empty = new Uint8Array();

afterEach(() => {
  globalThis.fetch = originalFetch;
  for (const [key, value] of Object.entries({
    VITE_PRAXIS_RELAY_URL: base,
    VITE_PRAXIS_RELAY_DOWN_URL: down,
  })) {
    if (value === undefined) delete process.env[key];
    else process.env[key] = value;
  }
});

// Use an independent wire encoder and a real Noise responder, without a listening socket.
async function peer(badHandshake = false) {
  process.env.VITE_PRAXIS_RELAY_URL = "https://relay.test/base";
  process.env.VITE_PRAXIS_RELAY_DOWN_URL = "http://127.0.0.1:9999/stream";
  const localStatic = generateNoiseKeyPair();
  const host = await createHost({
    v: 1,
    name: "Home",
    route: "home",
    key: Buffer.from(localStatic.publicKey).toString("base64url"),
    invite: "once",
  });
  const noise = createNoiseResponder({ localStatic, prologue: Buffer.from("praxis-relay/1/home/id") });
  const abort = new AbortController();
  const closed = Promise.withResolvers<Error>();
  const received = Promise.withResolvers<string>();
  const proof = Promise.withResolvers<{ key: string; signature: string; invite?: string }>();
  const messages: string[] = [];
  const confirmation = Promise.withResolvers<string>();
  let stream: ReadableStreamDefaultController<Uint8Array>;
  let keys: TransportKeys;
  let seq = 0;
  let pending = false;
  let auth = true;
  let cancelled = false;
  let failPost = false;
  const done = Promise.withResolvers<void>();
  const parts: Buffer[] = [];
  function frame(data: Uint8Array) {
    const len = Buffer.alloc(2);
    len.writeUInt16BE(data.length);
    return Buffer.concat([len, data]);
  }
  function encrypt(text: Uint8Array, more = 0) {
    return frame(keys.send.encryptWithAd(empty, Buffer.concat([Buffer.from([more]), text])));
  }
  globalThis.fetch = (async (url: string, init: RequestInit) => {
    if (url === "https://relay.test/base/v1/open") {
      expect(JSON.parse(String(init.body))).toEqual({ route: "home" });
      return Response.json({ id: "id", ticket: "ticket" });
    }
    const headers = new Headers(init.headers);
    expect(headers.get("authorization")).toBe("Bearer ticket");
    if (url === "http://127.0.0.1:9999/stream/v1/down") {
      return new Response(
        new ReadableStream<Uint8Array>({
          start(controller) {
            stream = controller;
          },
          cancel() {
            cancelled = true;
          },
        }),
      );
    }
    expect(url).toBe("https://relay.test/base/v1/up");
    expect(headers.get("x-sequence")).toBe(String(seq++));
    expect(pending).toBe(false);
    pending = true;
    const batch = Buffer.from(init.body as Uint8Array);
    expect(batch.length).toBeLessThanOrEqual(256 * 1024);
    for (let pos = 0; pos < batch.length;) {
      const len = batch.readUInt16BE(pos);
      const record = batch.subarray(pos + 2, pos + 2 + len);
      expect(record.length).toBe(len);
      pos += 2 + len;
      if (seq === 1) {
        expect(noise.readMessage(record).length).toBe(0);
        const second = frame(noise.writeMessage(empty));
        keys = noise.split();
        if (badHandshake) second[second.length - 1] ^= 1;
        stream.enqueue(second.subarray(0, 1));
        stream.enqueue(second.subarray(1, 11));
        stream.enqueue(second.subarray(11));
        continue;
      }
      const plain = keys.receive.decryptWithAd(empty, record);
      expect(plain.length).toBeLessThanOrEqual(60_001);
      parts.push(Buffer.from(plain.subarray(1)));
      if (plain[0] === 1) continue;
      expect(plain[0]).toBe(0);
      const json = Buffer.concat(parts.splice(0)).toString();
      if (auth) {
        proof.resolve(JSON.parse(json));
        auth = false;
      } else {
        if (json === "still-here") {
          confirmation.resolve(json);
          continue;
        }
        messages.push(json);
        if (messages.length === 2) done.resolve();
      }
    }
    await Bun.sleep(1);
    pending = false;
    if (failPost && seq >= 3) throw new Error("lost acknowledgment");
    return new Response(null, { status: 204 });
  }) as typeof fetch;
  return {
    host,
    noise,
    abort,
    closed,
    received,
    messages,
    confirmation,
    proof,
    encrypt,
    done,
    write: (data: Uint8Array) => stream.enqueue(data),
    cancelled: () => cancelled,
    posted: () => seq,
    loseAck: () => {
      failPost = true;
    },
    open: (invite?: string) => connect(host, invite, abort.signal, received.resolve, closed.resolve),
  };
}

test("pair with a signed handshake, ignore pings and preserve UTF-8 across records and ordered batches", async () => {
  const p = await peer();
  const connecting = p.open("once");
  const proof = await p.proof.promise;
  expect(proof.invite).toBe("once");
  expect(p.host.device.privateKey.extractable).toBe(false);
  expect(p.host).not.toHaveProperty("invite");
  const raw = Buffer.from(proof.key, "base64url");
  expect(raw.length).toBe(65);
  expect(proof.key).toBe(raw.toString("base64url"));
  expect(await deviceId(p.host)).toBe(createHash("sha256").update(raw).digest("hex").slice(0, 16));
  const key = await crypto.subtle.importKey("raw", raw, { name: "ECDSA", namedCurve: "P-256" }, false, [
    "verify",
  ]);
  expect(
    await crypto.subtle.verify(
      { name: "ECDSA", hash: "SHA-256" },
      key,
      Buffer.from(proof.signature, "base64url"),
      new Uint8Array(p.noise.handshakeHash()),
    ),
  ).toBe(true);
  p.write(p.encrypt(Buffer.from('{"confirm":"still-here"}')));
  expect(await p.confirmation.promise).toBe("still-here");
  const rpc = Buffer.from('{"result":"你好"}');
  p.write(
    Buffer.concat([
      p.encrypt(empty),
      p.encrypt(Buffer.from('{"permissions":["read","message"]}')),
      p.encrypt(empty),
      p.encrypt(rpc.subarray(0, 12), 1),
      p.encrypt(rpc.subarray(12)),
    ]),
  );
  const { send, permissions } = await connecting;
  expect(permissions).toEqual(["read", "message"]);
  expect(await p.received.promise).toBe(rpc.toString());
  const big = JSON.stringify({ text: "你".repeat(110_000) });
  send(big);
  send('{"id":2}');
  await p.done.promise;
  expect(p.messages).toEqual([big, '{"id":2}']);
  p.abort.abort();
  expect(p.cancelled()).toBe(true);
  expect(() => send("{}")).toThrow();
});

test("reconnect omits invite and closes on denied authorization", async () => {
  const p = await peer();
  const connecting = p.open();
  expect(await p.proof.promise).not.toHaveProperty("invite");
  p.write(p.encrypt(Buffer.from('{"error":"revoked"}')));
  await expect(connecting).rejects.toThrow("revoked");
  expect(p.cancelled()).toBe(true);
});

test("a lost POST response disconnects without replaying the write", async () => {
  const p = await peer();
  const connecting = p.open();
  await p.proof.promise;
  p.write(p.encrypt(Buffer.from('{"permissions":["read"]}')));
  const { send } = await connecting;
  p.loseAck();
  send('{"id":1}');
  expect((await p.closed.promise).message).toBe("lost acknowledgment");
  expect(p.messages).toEqual(['{"id":1}']);
  expect(p.cancelled()).toBe(true);
});

test("failed host authentication aborts before the browser posts its proof or invite", async () => {
  const p = await peer(true);
  await expect(p.open("once")).rejects.toThrow("authentication failed");
  expect(p.posted()).toBe(1);
  expect(p.cancelled()).toBe(true);
});

test("a corrupted final record never delivers the partially assembled RPC", async () => {
  const p = await peer();
  const connecting = p.open();
  await p.proof.promise;
  p.write(p.encrypt(Buffer.from('{"permissions":["read"]}')));
  await connecting;
  p.write(p.encrypt(Buffer.from('{"id":'), 1));
  const last = p.encrypt(Buffer.from("1}"));
  last[last.length - 1] ^= 1;
  p.write(last);
  const event = await Promise.race([p.received.promise, p.closed.promise]);
  expect(event).toBeInstanceOf(Error);
  expect(p.cancelled()).toBe(true);
});
