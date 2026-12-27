// Bind every HTTP request to the tab that owns its encrypted connection.
self.addEventListener("install", event => event.waitUntil(self.skipWaiting()));
self.addEventListener("activate", (event) => event.waitUntil(self.clients.claim()));
self.addEventListener("message", event => {
  if (event.data === "workspace-id") event.ports[0].postMessage(event.source.id);
});
self.addEventListener("fetch", (event) => {
  const url = new URL(event.request.url);
  switch (url.origin) {
    case self.location.origin:
      url.pathname.startsWith("/api/") && event.respondWith(forward(event, url));
  }
});

// Keep a single encoded part in flight. The next read needs host credit.
const PART = 1536 * 1024;

async function forward(event, url) {
  // Document navigations have no clientId. A workbench tags its links with its own
  // worker client ID. Never fall back to an arbitrary open window or forward the tag.
  const owner = url.searchParams.get("__praxis_frame");
  if (owner) url.searchParams.delete("__praxis_frame");
  const source = event.clientId || owner;
  const client = source && await self.clients.get(source);
  if (!client) return new Response("此链接缺少所属主机，请从原工作台打开或下载。",{status:409,headers:{"content-type":"text/plain; charset=utf-8"}});
  const request = event.request;
  const { signal } = request;
  signal.throwIfAborted();
  const reader = request.body?.getReader();
  const { port1, port2 } = new MessageChannel();
  const headers = {};
  for (const name of ["content-type", "range", "accept"]) {
    request.headers.has(name) && (headers[name] = request.headers.get(name));
  }
  const id = crypto.randomUUID();
  client.postMessage({ id, method: request.method, path: url.pathname + url.search, headers }, [port2]);
  return new Promise((resolve, reject) => {
    let stream;
    let closed = false;
    let rest = new Uint8Array();
    function finish(cancel = false) {
      if (closed) return;
      closed = true;
      signal.removeEventListener("abort", abort);
      if (cancel) port1.postMessage({ cancel: true });
      port1.close();
      void reader?.cancel().catch(() => {});
    }
    function fail(error, cancel) {
      if (closed) return;
      finish(cancel);
      if (stream) stream.error(error);
      else reject(error);
    }
    function abort() {
      fail(signal.reason, true);
    }
    async function next() {
      let binary = "";
      while (reader && binary.length < PART) {
        if (!rest.length) {
          const chunk = await reader.read();
          if (closed) return;
          if (chunk.done) break;
          rest = chunk.value;
        }
        const count = Math.min(rest.length, PART - binary.length, 32768);
        binary += String.fromCharCode(...rest.subarray(0, count));
        rest = rest.subarray(count);
      }
      port1.postMessage({ body: btoa(binary), more: binary.length === PART });
    }
    signal.addEventListener("abort", abort, { once: true });
    port1.onmessage = ({ data }) => {
      if (closed) return;
      if (data.ready || data.ack !== undefined) {
        void next().catch(error => fail(error, true));
      } else if (data.error) {
        fail(new Error(data.error), false);
      } else if (data.status) {
        const contents = [204, 205, 304].includes(data.status) || request.method === "HEAD" ? null :
          new ReadableStream({
            start(controller) { stream = controller; },
            cancel() { finish(true); },
          });
        resolve(new Response(contents, { status: data.status, headers: data.headers }));
      } else if (data.done) {
        stream?.close();
        finish();
      } else {
        stream.enqueue(Uint8Array.from(atob(data.chunk), (c) => c.charCodeAt(0)));
      }
    };
  });
}
