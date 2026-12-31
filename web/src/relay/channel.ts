import type { CipherState } from "./noise";

const EMPTY = new Uint8Array();
const CHUNK = 60_000;
const PAD_LIMIT = 2048;
const PAD_BLOCK = 128;
const MAX_MESSAGE = 16 * 1024 * 1024;
const RECORD_OVERHEAD = 2 + 1 + 16; // length, continuation and authentication tag
const MAX_QUEUE = MAX_MESSAGE + Math.ceil(MAX_MESSAGE / CHUNK) * RECORD_OVERHEAD;
const MIN_BATCH = 64 * 1024;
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
    if (rest.length >= size) {
      const bytes = rest.subarray(0, size);
      rest = rest.subarray(size);
      return bytes;
    }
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
    return read((header[0] << 8) | header[1]);
  };
}

export async function readMessage(receive: CipherState, readRecord: () => Promise<Uint8Array>) {
  const decoder = new TextDecoder("utf-8", { fatal: true });
  let size = 0;
  let message = "";
  for (;;) {
    const plain = receive.decryptWithAd(EMPTY, await readRecord());
    const more = plain[0] === 1;
    const padded = plain[0] === 2;
    if (
      plain.length > CHUNK + 1 || !(plain[0] === 0 || more || padded) ||
      (more && plain.length === 1) ||
      (padded && (size !== 0 || plain.length < 2 || plain[1] >= PAD_BLOCK || plain[1] > plain.length - 2))
    ) {
      throw new Error("加密记录格式错误");
    }
    const content = padded ? plain.subarray(2, plain.length - plain[1]) : plain.subarray(1);
    size += content.length;
    if (size > MAX_MESSAGE) throw new Error("主机消息过大");
    message += decoder.decode(content, { stream: more });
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
  const queue: Uint8Array<ArrayBuffer>[] = [];
  let queued = 0;
  let writing = false;
  let batchLimit = MIN_BATCH;

  async function flush() {
    // Collect synchronous RPC bursts into one POST without a timer.
    await Promise.resolve();
    while (queue.length) {
      signal.throwIfAborted();
      let size = 0;
      let count = 0;
      while (count < queue.length && size + queue[count].length <= batchLimit) {
        size += queue[count++].length;
      }
      const records = queue.splice(0, count);
      const batch = count === 1 ? records[0] : new Uint8Array(size);
      if (count > 1) {
        let offset = 0;
        for (const record of records) {
          batch.set(record, offset);
          offset += record.length;
        }
      }
      queued -= size;
      const start = performance.now();
      await post(batch);
      // Same four-second target as the connector. Tiny writes mostly measure RTT.
      if (size >= CHUNK) {
        const ms = Math.max(1, performance.now() - start);
        batchLimit = Math.min(MAX_BATCH, Math.max(MIN_BATCH, Math.floor(size * 4_000 / ms)));
      }
    }
    writing = false;
  }

  return (json: string, padding = false) => {
    signal.throwIfAborted();
    if (!json && writing) return;
    const bytes = encoder.encode(json);
    if (bytes.length > MAX_MESSAGE) throw new RangeError("消息过大");
    const records = Math.max(1, Math.ceil(bytes.length / CHUNK));
    const paddedSize = padding && bytes.length < PAD_LIMIT ? Math.ceil((bytes.length + 2) / PAD_BLOCK) * PAD_BLOCK : 0;
    const wireSize = paddedSize ? paddedSize + RECORD_OVERHEAD - 1 : bytes.length + records * RECORD_OVERHEAD;
    if (queued + wireSize > MAX_QUEUE) throw new RangeError("发送队列已满");
    let offset = 0;
    do {
      const chunk = bytes.subarray(offset, offset + CHUNK);
      offset += chunk.length;
      const plain = new Uint8Array(paddedSize || chunk.length + 1);
      if (paddedSize) {
        // The length byte and trailing zeroes are authenticated along with the payload.
        plain[0] = 2;
        plain[1] = paddedSize - chunk.length - 2;
        plain.set(chunk, 2);
      } else {
        plain[0] = Number(offset < bytes.length);
        plain.set(chunk, 1);
      }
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
