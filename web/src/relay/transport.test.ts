import { afterEach, expect, test } from "bun:test";
import { ml_kem768 } from "@noble/post-quantum/ml-kem.js";
import { ml_dsa65 } from "@noble/post-quantum/ml-dsa.js";
import { parseOffer } from "./hosts";
import { createHash } from "node:crypto";
import { createNoiseResponder, generateNoiseKeyPair, type TransportKeys } from "./noise";
import { connect, createHost, deviceId, HostAuthenticationError } from "./transport";

const originalFetch = globalThis.fetch;
const empty = new Uint8Array();

afterEach(() => {
  globalThis.fetch = originalFetch;
});

// Use an independent wire encoder and a real Noise responder, without a listening socket.
async function peer(fault?: "kem" | "signature" | "pin") {
  const localStatic = generateNoiseKeyPair();
  const signing = ml_dsa65.keygen();
  const pin = createHash("sha256").update(signing.publicKey).digest();
  if (fault === "pin") pin[0] ^= 1;
  const host = await createHost({
    v: 2,
    name: "Home",
    relay: "https://relay.test:8443/base",
    down: "http://down.test:9999/stream",
    route: "home",
    key: Buffer.concat([localStatic.publicKey, pin]).toString("base64url"),
    invite: "once",
  });
  const noise = createNoiseResponder({ localStatic, prologue: Buffer.from("praxis-relay/2/home/id") });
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
    if (url === "https://relay.test:8443/base/v1/open") {
      expect(JSON.parse(String(init.body))).toEqual({ route: "home" });
      return Response.json({ id: "id", ticket: "ticket" });
    }
    const headers = new Headers(init.headers);
    expect(headers.get("authorization")).toBe("Bearer ticket");
    if (url === "http://down.test:9999/stream/v1/down") {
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
    expect(url).toBe("https://relay.test:8443/base/v1/up");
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
        const { cipherText, sharedSecret } = ml_kem768.encapsulate(noise.readMessage(record));
        const reply = noise.writeMessage(empty, sharedSecret);
        keys = noise.split();
        const signed = Buffer.concat([Buffer.from("praxis-relay/2/host"), noise.handshakeHash(), cipherText]);
        const signature = ml_dsa65.sign(signed, signing.secretKey);
        if (fault === "signature") signature[0] ^= 1;
        if (fault === "kem") cipherText[0] ^= 1;
        const identity = Buffer.concat([signing.publicKey, signature]);
        const second = Buffer.concat([
          frame(Buffer.concat([cipherText, reply])),
          frame(keys.send.encryptWithAd(empty, identity)),
        ]);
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
  expect(p.host.pqRoot.extractable).toBe(false);
  expect(p.host).not.toHaveProperty("invite");
  const raw = Buffer.from(proof.key, "base64url");
  expect(raw.length).toBe(65 + 1952);
  expect(proof.key).toBe(raw.toString("base64url"));
  expect(await deviceId(p.host)).toBe(createHash("sha256").update(raw).digest("hex").slice(0, 32));
  const signed = Buffer.concat([Buffer.from("praxis-relay/2/device"), p.noise.handshakeHash(), raw]);
  const signature = Buffer.from(proof.signature, "base64url");
  expect(ml_dsa65.verify(signature.subarray(64), signed, raw.subarray(65))).toBe(true);
  const key = await crypto.subtle.importKey(
    "raw",
    raw.subarray(0, 65),
    { name: "ECDSA", namedCurve: "P-256" },
    false,
    ["verify"],
  );
  expect(
    await crypto.subtle.verify({ name: "ECDSA", hash: "SHA-256" }, key, signature.subarray(0, 64), signed),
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

test("the invitation supplies the host's relay and optional download address", () => {
  const offer = { v: 2, route: "home", key: "key", invite: "once", name: "Home" };
  const parse = (urls: object) =>
    parseOffer(Buffer.from(JSON.stringify({ ...offer, ...urls })).toString("base64url"));
  const relay = "https://relay.example";
  const down = "https://down.example";
  expect(parse({ relay }).relay).toBe(relay);
  expect(parse({ relay, down }).down).toBe(down);
  expect(() => parse({})).toThrow();
  expect(() => parse({ relay, down: null })).toThrow();
});

test("invalid host endpoints are rejected before the browser contacts a relay", async () => {
  const p = await peer();
  let opened = false;
  globalThis.fetch = (async () => {
    opened = true;
    throw new Error();
  }) as typeof fetch;
  p.host.down = "ftp://invalid.example";
  await expect(p.open()).rejects.toThrow("中继地址无效");
  delete p.host.down;
  p.host.relay = "https://user@relay.example";
  await expect(p.open()).rejects.toThrow("中继地址无效");
  expect(opened).toBe(false);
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

test("old invitations cannot start a connection", () => {
  const offer = { v: 1, relay: "https://relay.example", name: "Home", route: "home", key: "old", invite: "once" };
  expect(() => parseOffer(Buffer.from(JSON.stringify(offer)).toString("base64url"))).toThrow();
});

test("a bookmark missing its post-quantum key fails before allocating a relay ticket", async () => {
  const p = await peer();
  Reflect.deleteProperty(p.host, "pqRoot");
  let opened = false;
  globalThis.fetch = (async () => {
    opened = true;
    throw new Error();
  }) as typeof fetch;
  await expect(p.open()).rejects.toBeInstanceOf(HostAuthenticationError);
  expect(opened).toBe(false);
});

for (const fault of ["kem", "signature", "pin"] as const) {
  test(`invalid ${fault} aborts before the browser posts its proof or invite`, async () => {
    const p = await peer(fault);
    await expect(p.open("once")).rejects.toBeInstanceOf(HostAuthenticationError);
    expect(p.posted()).toBe(1);
    expect(p.cancelled()).toBe(true);
  });
}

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
