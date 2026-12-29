import { afterEach, expect, test } from "bun:test";
import { memoryStorage, useAppStore } from "../stores/app";
import { insertQuote, messageId, messageReferences, readMessage } from "../features/chat/messageReference";
import { checkReply } from "./replies";
import type { RpcSocket } from "./client";
import {
  ConnectionSwitchedError,
  workbenchConnections,
  listConnections,
  showConnectedSession,
  activateConnection,
  closeConnection,
  openConnection,
  rpc,
  type Connection,
} from "./connection";
import type { SyncPlatform } from "./sync";
import { PRAXIS_PROTOCOL_VERSION, type SessionEvent } from "./types.generated";

interface Frame {
  id: number;
  method: string;
  params?: Record<string, unknown>;
}

class FakeSocket implements RpcSocket {
  readyState: number = WebSocket.CONNECTING;
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: string }) => void) | null = null;
  onclose: ((event: { code: number }) => void) | null = null;
  readonly frames: Frame[] = [];
  readonly held: Array<{ method: string; release: (result: unknown) => void }> = [];

  constructor(host: FakeHost) {
    queueMicrotask(() => {
      if (this.readyState !== WebSocket.CONNECTING) return;
      this.readyState = WebSocket.OPEN;
      this.onopen?.();
    });
    this.host = host;
  }

  private readonly host: FakeHost;

  send(raw: string): void {
    const frame = JSON.parse(raw) as Frame;
    this.frames.push(frame);
    this.host.handle(this, frame);
  }

  close(): void {
    this.readyState = WebSocket.CLOSED;
  }

  /** The host goes away without a clean close. */
  drop(): void {
    this.readyState = WebSocket.CLOSED;
    this.onclose?.({ code: 1006 });
  }

  notify(subscription: string, result: unknown): void {
    this.onmessage?.({
      data: JSON.stringify({ method: "session/notification", params: { subscription, result } }),
    });
  }

  count(method: string): number {
    return this.frames.filter((frame) => frame.method === method).length;
  }
}

/** A daemon that answers just enough of the protocol for the sync manager to attach. */
class FakeHost {
  readonly sockets: FakeSocket[] = [];
  identity = "same-host";
  identityFailures = 0;
  readonly history: Record<string, SessionEvent[]> = {};
  readonly hold = new Set<string>();

  socket(): RpcSocket {
    const socket = new FakeSocket(this);
    this.sockets.push(socket);
    return socket;
  }

  handle(socket: FakeSocket, frame: Frame): void {
    const { id, method, params = {} } = frame;
    const reply = (result: unknown) =>
      socket.onmessage?.({ data: JSON.stringify({ id, result }) });
    if (this.hold.has(method)) {
      socket.held.push({ method, release: reply });
      return;
    }
    switch (method) {
      case "bot/delivery":
        if(this.identityFailures>0){
          this.identityFailures--;
          socket.onmessage?.({data:JSON.stringify({id,error:{code:-32000,message:"temporary"}})});
        }else reply({public_key:this.identity});
        break;
      case "initialize":
        reply({ protocol: PRAXIS_PROTOCOL_VERSION });
        break;
      case "events/watch":
        reply("watch");
        break;
      case "session/subscribe":
        reply(`session:${String(params.session_id)}`);
        break;
      case "session/historyAround":
        reply({ session_id: params.session_id, events: this.history[String(params.session_id)] ?? [] });
        break;
      case "session/historyPage":
        reply({ events: this.history[String(params.session_id)] ?? [], has_more: false });
        break;
      case "session/pending":
        reply({ pending: [], paused: false });
        break;
      case "ui/panels":
        reply({ panels: [] });
        break;
      case "forum/list":
        socket.onmessage?.({
          data: JSON.stringify({ id, error: { code: -32601, message: "Method not found" } }),
        });
        break;
      default:
        reply({});
    }
  }
}

const platform: SyncPlatform = {
  unlockAudio() {},
  play() {},
  toastError() {},
  notify() {},
  isVisible: () => true,
  focus() {},
};

function open(host: FakeHost, key: string): Connection {
  return openConnection({
    key,
    socketFactory: () => host.socket(),
    storage: memoryStorage(),
    platform,
  });
}

async function until(predicate: () => boolean, what: string): Promise<void> {
  for (let i = 0; i < 600; i++) {
    if (predicate()) return;
    await Bun.sleep(5);
  }
  throw new Error(`timed out waiting for ${what}`);
}

async function attach(conn: Connection, sessionId: string): Promise<void> {
  await until(() => conn.client.getState() === "connected", `${conn.key} to connect`);
  await conn.sync.setActiveSession(sessionId);
  await until(
    () => conn.sync["sessionSub"]?.sessionId === sessionId,
    `${conn.key} to subscribe ${sessionId}`,
  );
}

function event(seq: number, text: string): SessionEvent {
  return {
    seq,
    cursor: seq,
    at: "2026-12-27T00:00:00Z",
    turn_id: "t1",
    kind: "user_message",
    payload: { text },
  };
}

function texts(conn: Connection, sessionId: string): unknown[] {
  return conn.store
    .getState()
    .sessions[sessionId].events.map((e) => (e.payload as { text: string }).text);
}

afterEach(() => {
  closeConnection("host-a");
  closeConnection("host-b");
});

test("two hosts with the same session id keep their own history, drafts, tabs and storage", async () => {
  const hostA = new FakeHost();
  const hostB = new FakeHost();
  hostA.history["same-id"] = [event(1, "from A")];
  hostB.history["same-id"] = [event(1, "from B")];
  const a = open(hostA, "host-a");
  const b = open(hostB, "host-b");
  a.start();
  b.start();
  await attach(a, "same-id");
  await attach(b, "same-id");

  expect(texts(a, "same-id")).toEqual(["from A"]);
  expect(texts(b, "same-id")).toEqual(["from B"]);

  a.store.getState().setDraftText("same-id", "draft on A");
  b.store.getState().setDraftText("same-id", "draft on B");
  a.store.getState().selectSession("same-id");
  b.store.getState().selectSession("other");

  activateConnection("host-a");
  expect(useAppStore.getState().drafts["same-id"].text).toBe("draft on A");
  expect(useAppStore.getState().openTabs).toEqual(["same-id"]);
  activateConnection("host-b");
  expect(useAppStore.getState().drafts["same-id"].text).toBe("draft on B");
  expect(useAppStore.getState().openTabs).toEqual(["other"]);
  expect(a.store.getState().drafts["same-id"].text).toBe("draft on A");
  expect(a.storage.getItem("praxis-open-tabs")).toBe(JSON.stringify(["same-id"]));
  expect(b.storage.getItem("praxis-open-tabs")).toBe(JSON.stringify(["other"]));

  hostA.sockets[0].notify("session:same-id", { type: "event", ...event(2, "A again") });
  expect(texts(a, "same-id")).toEqual(["from A", "A again"]);
  expect(texts(b, "same-id")).toEqual(["from B"]);
});

test("requests go to the active instance and a reply is delivered to the host that took them", async () => {
  const hostA = new FakeHost();
  const hostB = new FakeHost();
  hostA.hold.add("session/show");
  const a = open(hostA, "host-a");
  const b = open(hostB, "host-b");
  a.start();
  b.start();
  await until(() => a.client.getState() === "connected" && b.client.getState() === "connected", "both hosts");

  activateConnection("host-a");
  const pending = rpc.call("session/show", { session_id: "same-id" });
  await until(() => hostA.sockets[0].held.length === 1, "host A to receive the request");
  activateConnection("host-b");
  hostA.sockets[0].held[0].release({ name: "from A" });

  // Host A answered while host B was in front: the reply waits, nothing reaches B.
  let delivered = false;
  void pending.then(() => {
    delivered = true;
  });
  await Bun.sleep(20);
  expect(delivered).toBe(false);
  expect(hostB.sockets[0].count("session/show")).toBe(0);

  await rpc.call("session/show", { session_id: "same-id" });
  expect(hostB.sockets[0].count("session/show")).toBe(1);

  // Returning to host A delivers the reply there; a fresh call on B is not held back either.
  activateConnection("host-a");
  expect(await pending).toEqual({ name: "from A" });
  activateConnection("host-b");
  expect(await rpc.call("session/show", { session_id: "same-id" })).toEqual({});
});

test("a reply whose host is closed before the user returns is rejected", async () => {
  const hostA = new FakeHost();
  const hostB = new FakeHost();
  hostA.hold.add("session/show");
  const a = open(hostA, "host-a");
  const b = open(hostB, "host-b");
  a.start();
  b.start();
  await until(() => a.client.getState() === "connected" && b.client.getState() === "connected", "both hosts");

  activateConnection("host-a");
  const pending = rpc.call("session/show", { session_id: "same-id" });
  await until(() => hostA.sockets[0].held.length === 1, "host A to receive the request");
  activateConnection("host-b");
  closeConnection("host-a");
  await expect(pending).rejects.toBeInstanceOf(ConnectionSwitchedError);
});

test("a subscription stops delivering once its instance is left and unsubscribes there", async () => {
  const hostA = new FakeHost();
  const hostB = new FakeHost();
  const a = open(hostA, "host-a");
  const b = open(hostB, "host-b");
  a.start();
  b.start();
  await until(() => a.client.getState() === "connected" && b.client.getState() === "connected", "both hosts");

  activateConnection("host-a");
  const seen: unknown[] = [];
  const sub = await rpc.subscribe("session/subscribe", { session_id: "probe", after: 0 }, (n) => seen.push(n));
  hostA.sockets[0].notify("session:probe", { type: "event", ...event(1, "one") });
  expect(seen).toHaveLength(1);

  activateConnection("host-b");
  hostA.sockets[0].notify("session:probe", { type: "event", ...event(2, "two") });
  expect(seen).toHaveLength(1);

  await sub.unsubscribe();
  expect(hostA.sockets[0].count("session/unsubscribe")).toBe(1);
  expect(hostB.sockets[0].count("session/unsubscribe")).toBe(0);
});

test("reconnecting one instance resubscribes only its own session and keeps its draft", async () => {
  const hostA = new FakeHost();
  const hostB = new FakeHost();
  hostA.history["same-id"] = [event(1, "from A")];
  hostB.history["same-id"] = [event(1, "from B")];
  const a = open(hostA, "host-a");
  const b = open(hostB, "host-b");
  a.start();
  b.start();
  await attach(a, "same-id");
  await attach(b, "same-id");
  a.store.getState().setDraftText("same-id", "keep me");

  const old = hostA.sockets[0];
  old.drop();
  await until(() => hostA.sockets.length === 2 && a.client.getState() === "connected", "host A to reconnect");
  await until(() => hostA.sockets[1].count("session/subscribe") === 1, "host A to resubscribe");
  await until(() => a.sync["sessionSub"]?.sessionId === "same-id", "host A to hold the new subscription");

  expect(a.store.getState().drafts["same-id"].text).toBe("keep me");
  expect(texts(a, "same-id")).toEqual(["from A"]);
  expect(hostB.sockets).toHaveLength(1);
  expect(b.client.getState()).toBe("connected");
  expect(hostB.sockets[0].count("session/subscribe")).toBe(1);

  old.notify("session:same-id", { type: "event", ...event(9, "stale socket") });
  expect(texts(a, "same-id")).toEqual(["from A"]);
  hostA.sockets[1].notify("session:same-id", { type: "event", ...event(2, "live") });
  expect(texts(a, "same-id")).toEqual(["from A", "live"]);
  expect(texts(b, "same-id")).toEqual(["from B"]);
});

test("closing one instance leaves the other running, and uploads stay per instance", async () => {
  const hostA = new FakeHost();
  const hostB = new FakeHost();
  hostA.history["same-id"] = [event(1, "from A")];
  hostB.history["same-id"] = [event(1, "from B")];
  const a = open(hostA, "host-a");
  const b = open(hostB, "host-b");
  a.start();
  b.start();
  await attach(a, "same-id");
  await attach(b, "same-id");

  // An upload that started on A stays A's while B is in front; B's same-named file is its own.
  const uploadA = new AbortController();
  const uploadB = new AbortController();
  a.uploads.register("same-id", "file-1", uploadA);
  activateConnection("host-b");
  b.uploads.register("same-id", "file-1", uploadB);
  expect(a.uploads.isCurrent("file-1", uploadA)).toBe(true);
  expect(b.uploads.isCurrent("file-1", uploadB)).toBe(true);
  expect(a.uploads.isCurrent("file-1", uploadB)).toBe(false);
  a.store.getState().updateDraftFile("same-id", "file-1", { uploading: false, path: "/tmp/a" });
  expect(a.store.getState().drafts["same-id"]).toBeUndefined();
  a.uploads.abort("file-1");
  expect(uploadA.signal.aborted).toBe(true);
  expect(uploadB.signal.aborted).toBe(false);

  closeConnection("host-a");
  expect(a.client.getState()).toBe("disconnected");
  expect(b.client.getState()).toBe("connected");
  expect(useAppStore.getState()).toBe(b.store.getState());
  hostB.sockets[0].notify("session:same-id", { type: "event", ...event(2, "still live") });
  expect(texts(b, "same-id")).toEqual(["from B", "still live"]);
  expect(a.store.getState().sessions).toEqual({});
  expect(uploadB.signal.aborted).toBe(false);
});


test("a global message reference reads only the connected source and preserves the destination", async () => {
  const hostA = new FakeHost();
  const hostB = new FakeHost();
  hostA.identity = "alpha_A-1";
  hostB.identity = "beta";
  hostA.history.same = [event(2, "adjacent"), event(3, "from A\nsecond line")];
  hostB.history.same = [event(3, "from B")];
  const a = openConnection({ key: "host-a", platform, socketFactory: () => hostA.socket() }, workbenchConnections);
  const b = openConnection({ key: "host-b", platform, socketFactory: () => hostB.socket() }, workbenchConnections);
  a.start();
  b.start();
  await until(() => a.instanceKey === hostA.identity && b.instanceKey === hostB.identity, "two host identities");
  const id = await messageId(a, "same", 3);
  expect(id).not.toBe(await messageId(b, "same", 3));
  const draft = `比较 ${id} 和 ${id}0`;
  const [ref] = messageReferences(draft);
  const { source, text } = await readMessage(b, ref);
  expect(source).toBe(a);
  expect(text).toBe("from A\nsecond line");
  const quoted = insertQuote(draft, ref, text);
  expect(quoted).toContain(`> ${id}\n> from A\n> second line\n\n 和 ${id}0`);
  expect(messageReferences(quoted).map(r => r.seq)).toEqual([30]);
  expect(b.isPresented()).toBe(true);
  await expect(readMessage(b, { ...ref, seq: 4 })).rejects.toThrow("未找到");
  closeConnection(a.key);
  await expect(readMessage(b, ref)).rejects.toThrow("来源主机未连接");
  expect(hostB.sockets[0].count("session/historyAround")).toBe(0);
});

test("an attached owner answers and checks only the target even with identical decision IDs", async () => {
  const hostA = new FakeHost();
  const hostB = new FakeHost();
  const a = open(hostA, "host-a");
  const b = open(hostB, "host-b");
  activateConnection(a.key);
  expect(showConnectedSession(b, "same")).toBe(false);
  a.start();
  b.start();
  await attach(a, "same");
  await attach(b, "same");
  expect(listConnections().map(c => c.key)).toEqual([a.key, b.key]);
  const target = { session_id: "same", decision_id: "id" };
  for (const c of [a,b]) c.store.getState().upsertDecision({ ...target, kind: "write", summary: "edit", seq: 1, raw: {} });
  hostB.hold.add("decision/answer");
  const answer = b.answer({ ...target, accepted: true });
  await until(() => hostB.sockets[0].held.length === 1, "B to receive reply");
  b.store.getState().removeDecision("same", "id");
  hostB.sockets[0].held[0].release({ resolved: false });
  await answer;
  expect(Object.values(b.replies.getState())[0].state).toBe("unknown");
  expect(hostB.sockets[0].count("decision/get")).toBe(1);
  hostB.hold.add("decision/get");
  const check = checkReply(b, target);
  await until(() => hostB.sockets[0].held.length === 2, "B to receive reconciliation");
  hostB.sockets[0].held[1].release({ resolution: { accepted: false } });
  await check;
  expect(Object.values(b.replies.getState())[0].message).toBe("主机记录为未接受");
  expect(hostB.sockets[0].count("decision/answer")).toBe(1);
  expect(hostA.sockets[0].count("decision/answer")).toBe(0);
  expect(hostA.sockets[0].count("decision/get")).toBe(0);
  expect(Object.keys(a.store.getState().decisions)).toHaveLength(1);
  expect(useAppStore.getState()).toBe(a.store.getState());
  expect(showConnectedSession(b, "target")).toBe(true);
  expect(useAppStore.getState().activeSessionId).toBe("target");
  closeConnection(b.key);
  expect(showConnectedSession(b, "target")).toBe(false);
});

test("shared approvals wait through a failed identity lookup and recover on the same connection", async()=>{
  const host=new FakeHost();
  const conn=openConnection({key:"verified",platform,socketFactory:()=>host.socket()},workbenchConnections);
  conn.start();
  await until(()=>conn.instanceKey==="same-host","identity");
  host.identityFailures=1;
  host.sockets[0].drop();
  await until(()=>host.sockets.length===2 && !host.identityFailures,"identity failure");
  expect(conn.canReply()).toBe(false);
  await until(()=>conn.canReply(),"identity recovery");
  expect(host.sockets).toHaveLength(2);
});
