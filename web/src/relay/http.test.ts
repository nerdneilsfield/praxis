import { expect, test } from "bun:test";
import { RelayHttp } from "./http";

const MiB = 1024 * 1024;
const url = "https://relay.test/api/ports";
const worker = new Function("self", await Bun.file(new URL("../../public/relay-worker.js", import.meta.url)).text());
type Frame = { id: string; body: string; more: boolean; cancel?: boolean; method?: string };

// Run the shipped fetch handler with a real Request and MessageChannel, replacing
// only the browser's client lookup and the encrypted link to the host.
function fetchThroughWorker(request: Request, send: (frame: Frame) => void, close = (e: Error) => { throw e; }) {
  const http = new RelayHttp(close);
  let fetch!: (event: unknown) => void;
  worker({
    location: new URL(url),
    addEventListener(name: string, listener: typeof fetch) {
      if (name === "fetch") fetch = listener;
    },
    clients: { get: async () => ({
      postMessage(head: Parameters<RelayHttp["start"]>[0], [port]: MessagePort[]) {
        http.start(head, port, frame => send(frame as Frame));
      },
    }) },
  });
  const response = new Promise<Response>(respondWith => fetch({ request, clientId:"originating-frame", respondWith }));
  return { http, response };
}

for (const size of [11, 12, 16]) {
  test(`worker and relay preserve ${size} MiB across ACKs`, async () => {
    let offset = 0;
    const body = Buffer.alloc(size * MiB, 253);
    const { http, response } = fetchThroughWorker(new Request(url, { method: "POST", body }), frame => {
      expect(frame.method).toBe(offset ? undefined : "POST");
      expect(frame.body.length).toBeLessThanOrEqual(2 * MiB);
      const part = Buffer.from(frame.body, "base64");
      expect(part.equals(body.subarray(offset, offset + part.length))).toBe(true);
      offset += part.length;
      if (frame.more) http.receive({ http: frame.id, ack: offset });
      else {
        http.receive({ http: frame.id, status: 204 });
        http.receive({ http: frame.id, done: true });
      }
    });
    expect((await response).status).toBe(204);
    expect(offset).toBe(body.length);
  });
}

test("Request abort after first ACK stops reads and prevents dispatch", async () => {
  const controller = new AbortController();
  let read = 0;
  let stopped = false;
  const body = new ReadableStream({
    pull(c) {
      c.enqueue(new Uint8Array(65536));
      read += 65536;
      if (read === 16 * MiB) c.close();
    },
    cancel() { stopped = true; },
  }, { highWaterMark: 0 });
  const request = new Request(url, { method: "POST", body, signal: controller.signal });
  const cancelled = Promise.withResolvers<void>();
  let parts = 0;
  const { http, response } = fetchThroughWorker(request, frame => {
    if (frame.cancel) return cancelled.resolve();
    parts++;
    expect(frame.more).toBe(true);
    expect(read).toBe(1.5 * MiB);
    http.receive({ http: frame.id, ack: read });
    controller.abort();
  });
  await expect(response).rejects.toMatchObject({ name: "AbortError" });
  await cancelled.promise;
  expect(stopped).toBe(true);
  expect(parts).toBe(1);
});

test("response stream cancellation reaches the host", async () => {
  const cancelled = Promise.withResolvers<void>();
  const { http, response } = fetchThroughWorker(new Request(url), frame => {
    if (frame.cancel) cancelled.resolve();
    else http.receive({ http: frame.id, status: 200 });
  });
  await (await response).body!.cancel();
  await cancelled.promise;
});

test("disconnect rejects a pending upload and drops late ACKs", async () => {
  let parts = 0;
  const { http, response } = fetchThroughWorker(new Request(url, { method: "POST", body: new Uint8Array(2 * MiB) }), frame => {
    parts++;
    http.disconnect();
    http.receive({ http: frame.id, ack: 1.5 * MiB });
  });
  await expect(response).rejects.toThrow("主机已断开");
  expect(parts).toBe(1);
});

test("a full queue rejecting continuation and cancellation closes the connection", async () => {
  const full = new RangeError("发送队列已满");
  let closed: Error | undefined;
  const sent: Frame[] = [];
  const { http, response } = fetchThroughWorker(new Request(url, { method: "POST", body: new Uint8Array(2 * MiB) }), frame => {
    sent.push(frame);
    if (sent.length > 1) throw full;
    http.receive({ http: frame.id, ack: 1.5 * MiB });
  }, error => { closed = error; http.disconnect(); });
  await expect(response).rejects.toThrow("发送队列已满");
  expect(sent[2]).toEqual({ id: sent[0].id, cancel: true });
  expect(closed).toBe(full);
});

test("host quota rejection stops an oversized request before EOF", async () => {
  let read = 0;
  const body = new ReadableStream({
    pull(c) {
      c.enqueue(new Uint8Array(65536));
      read += 65536;
      if (read === 32 * MiB) c.close();
    },
  }, { highWaterMark: 0 });
  let received = 0;
  const { http, response } = fetchThroughWorker(new Request(url, { method: "POST", body }), frame => {
    received += Buffer.from(frame.body, "base64").length;
    if (received > 16 * MiB) http.receive({ http: frame.id, error: "HTTP request exceeds 16 MiB" });
    else http.receive({ http: frame.id, ack: received });
  });
  await expect(response).rejects.toThrow("HTTP request exceeds 16 MiB");
  expect(read).toBe(16.5 * MiB);
});


test("navigation without a client forwards only through the originating workspace and strips its id", async()=>{
  let handle!:(event:unknown)=>void;
  const selected:string[]=[];
  worker({location:new URL(url),addEventListener(name:string,listener:typeof handle){if(name==="fetch")handle=listener;},
    clients:{get:async(id:string)=>{
      selected.push(id);
      if(id!=="frame-a")return;
      return {postMessage(head:{path:string},[port]:MessagePort[]){
        expect(head.path).toBe("/api/ports?part=3");
        port.postMessage({status:204});port.postMessage({done:true});port.close();
      }};
    }}
  });
  const navigate=(query:string)=>new Promise<Response>(respondWith=>handle({clientId:"",request:new Request(url+query),respondWith}));
  expect((await navigate("")).status).toBe(409);
  expect((await navigate("?__praxis_frame=old")).status).toBe(409);
  expect((await navigate("?part=3&__praxis_frame=frame-a")).status).toBe(204);
  expect(selected).toEqual(["old","frame-a"]);
});
