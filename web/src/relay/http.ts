type RequestHead = { id: string; method: string; path: string; headers: Record<string, string> };
type Reply = { http: string; status?: number; ack?: number; done?: boolean; error?: string };

export class RelayHttp {
  private pending = new Map<string, MessagePort>();

  constructor(private close: (error: Error) => void) {}

  receive(frame: Reply) {
    const port = this.pending.get(frame.http);
    if (!port) return;
    port.postMessage(frame);
    if (frame.done || frame.error) this.finish(frame.http, port);
  }

  private finish(id: string, port: MessagePort) {
    this.pending.delete(id);
    port.onmessage = null;
    port.close();
  }

  disconnect() {
    for (const http of this.pending.keys()) this.receive({ http, error: "主机已断开" });
  }

  start(head: RequestHead, port: MessagePort, send: (frame: unknown) => void) {
    const { id } = head;
    let started = false;
    const cancel = () => {
      this.finish(id, port);
      if (!started) return;
      try {
        send({ id, cancel: true });
      } catch (error) {
        // Dropping the download cancels the peer via the shared relay lease.
        this.close(error as Error);
      }
    };
    this.pending.set(id, port);
    port.onmessage = ({ data }) => {
      if (data.cancel) return cancel();
      try {
        send({ ...(started ? { id } : head), body: data.body, more: data.more });
        started = true;
      } catch (error) {
        port.postMessage({ error: String(error) });
        cancel();
      }
    };
    port.postMessage({ ready: true });
  }
}
