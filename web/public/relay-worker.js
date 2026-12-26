// Bind every HTTP request to the tab that owns its encrypted connection.
self.addEventListener("activate", (event) => event.waitUntil(self.clients.claim()));
self.addEventListener("fetch", (event) => {
  const url = new URL(event.request.url);
  switch (url.origin) {
    case self.location.origin:
      url.pathname.startsWith("/api/") && event.respondWith(forward(event, url));
  }
});

async function forward(event, url) {
  const client = await self.clients.get(event.clientId);
  const { port1, port2 } = new MessageChannel();
  const request = event.request;
  const body = new Uint8Array(await request.arrayBuffer());
  let binary = "";
  for (let i = 0; i < body.length; i += 32768) {
    binary += String.fromCharCode(...body.subarray(i, i + 32768));
  }
  const id = crypto.randomUUID();
  const headers = {};
  for (const name of ["content-type", "range", "accept"]) {
    request.headers.has(name) && (headers[name] = request.headers.get(name));
  }
  client.postMessage({ id, method: request.method, path: url.pathname + url.search, headers, body: btoa(binary) }, [port2]);
  return new Promise((resolve, reject) => {
    let stream;
    port1.onmessage = ({ data }) => {
      switch (true) {
        case Boolean(data.error):
          stream ? stream.error(new Error(data.error)) : reject(new Error(data.error));
          port1.close();
          break;
        case Boolean(data.status): {
          const contents = [204, 205, 304].includes(data.status) || request.method.startsWith("HEAD") ? null :
            new ReadableStream({ start(controller) { stream = controller; } });
          resolve(new Response(contents, { status: data.status, headers: data.headers }));
          break;
        }
        case Boolean(data.done):
          stream?.close();
          port1.close();
          break;
        default:
          stream.enqueue(Uint8Array.from(atob(data.chunk), (c) => c.charCodeAt(0)));
      }
    };
  });
}
