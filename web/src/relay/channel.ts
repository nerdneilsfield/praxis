import type { CipherState } from "./noise";

const EMPTY = new Uint8Array();
const CHUNK = 60_000;
const MAX_MESSAGE = 16 * 1024 * 1024;
const RECORD_OVERHEAD = 2 + 1 + 16; // length, continuation and authentication tag
const MAX_QUEUE = MAX_MESSAGE + Math.ceil(MAX_MESSAGE / CHUNK) * RECORD_OVERHEAD;
const MAX_BATCH = 256 * 1024;
const encoder = new TextEncoder();

export function frame(bytes: Uint8Array) {
  const record = new Uint8Array(2 + bytes.length);
  new DataView(record.buffer).setUint16(0, bytes.length);
  record.set(bytes, 2);
  return record;
}

// The handshake and subsequent encrypted records share the same HTTP byte stream.
export function recordReader(reader: ReadableStreamDefaultReader<Uint8Array>) {
  let rest: Uint8Array = EMPTY;
  async function read(size: number) {
    const bytes = new Uint8Array(size);
    let offset = 0;
    while (offset < size) {
      if (!rest.length) {
        const next = await reader.read();
        if (next.done) throw new Error("中继连接已断开");
        rest = next.value;
      }
      const count = Math.min(size - offset, rest.length);
      bytes.set(rest.subarray(0, count), offset);
      rest = rest.subarray(count);
      offset += count;
    }
    return bytes;
  }
  return async () => {
    const header = await read(2);
    return read(new DataView(header.buffer).getUint16(0));
  };
}

export async function readMessage(receive: CipherState, readRecord: () => Promise<Uint8Array>) {
  const decoder = new TextDecoder("utf-8", { fatal: true });
  let size = 0;
  let message = "";
  for (;;) {
    const plain = receive.decryptWithAd(EMPTY, await readRecord());
    const more = plain[0];
    if ((more !== 0 && more !== 1) || plain.length > CHUNK + 1 || (more && plain.length === 1)) {
      throw new Error("加密记录格式错误");
    }
    size += plain.length - 1;
    if (size > MAX_MESSAGE) throw new Error("主机消息过大");
    message += decoder.decode(plain.subarray(1), { stream: more === 1 });
    if (!more) return message;
  }
}

// Only one POST can be outstanding. An ambiguous outcome ends this connection.
export function messageWriter(
  send: CipherState,
  post: (batch: Uint8Array<ArrayBuffer>) => Promise<void>,
  close: (error: Error) => void,
  signal: AbortSignal,
) {
  const queue: Uint8Array[] = [];
  let queued = 0;
  let writing = false;

  async function flush() {
    // Collect synchronous RPC bursts into one POST without a timer.
    await Promise.resolve();
    while (queue.length) {
      signal.throwIfAborted();
      let size = 0;
      let count = 0;
      while (count < queue.length && size + queue[count].length <= MAX_BATCH) {
        size += queue[count++].length;
      }
      const batch = new Uint8Array(size);
      let offset = 0;
      for (const record of queue.splice(0, count)) {
        batch.set(record, offset);
        offset += record.length;
      }
      queued -= size;
      await post(batch);
    }
    writing = false;
  }

  return (json: string) => {
    signal.throwIfAborted();
    if (!json && writing) return;
    const bytes = encoder.encode(json);
    if (bytes.length > MAX_MESSAGE) throw new RangeError("消息过大");
    const records = Math.max(1, Math.ceil(bytes.length / CHUNK));
    if (queued + bytes.length + records * RECORD_OVERHEAD > MAX_QUEUE) throw new RangeError("发送队列已满");
    // A single final record without payload is an encrypted keepalive.
    let offset = 0;
    do {
      const chunk = bytes.subarray(offset, offset + CHUNK);
      offset += chunk.length;
      const plain = new Uint8Array(chunk.length + 1);
      plain[0] = Number(offset < bytes.length);
      plain.set(chunk, 1);
      const record = frame(send.encryptWithAd(EMPTY, plain));
      queue.push(record);
      queued += record.length;
    } while (offset < bytes.length);
    if (!writing) {
      writing = true;
      void flush().catch(close);
    }
  };
}
