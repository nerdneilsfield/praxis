import { listConnections, type Connection } from "../../rpc/connection";
import type { SessionEvent } from "../../rpc/types.generated";
import { extractAssistantFromModelOutput, parseUserAttachments } from "./chatMarkdown";

// Hosted workbenches already identify the daemon. Standalone Web has only its own connection.
async function ownerKey(conn: Connection) {
  if (conn.instanceKey) {
    if (conn.identityPending.getState()) throw new Error("正在核对主机身份，请稍后再试");
    return conn.instanceKey;
  }
  const auth = conn.client.getInitInfo();
  const identity = (await conn.client.call("bot/delivery", { op: "identity" })) as { public_key?: string };
  if (!auth || conn.client.getInitInfo() !== auth || !identity.public_key)
    throw new Error("无法确认来源主机");
  return identity.public_key;
}

export async function messageId(conn: Connection, sessionId: string, seq: number) {
  return `@message:${await ownerKey(conn)}/${sessionId}#${seq}`;
}

export function messageReferences(text: string) {
  const refs = [];
  // Ignore the Markdown block quotes we have already inserted.
  for (const match of text.matchAll(/^>.*$|@message:([\w-]+)\/([\w.-]+)#([1-9]\d*)(?![\w#])/gm)) {
    const [id, host, session_id, number] = match;
    const seq = Number(number);
    if (Number.isSafeInteger(seq)) refs.push({ id, host, session_id, seq, index: match.index });
  }
  return refs;
}

type Reference = ReturnType<typeof messageReferences>[number];

export function quoteMessage(id: string, text: string) {
  return `> ${id}\n${text.replace(/\r\n?/g, "\n").replace(/^/gm, "> ")}\n\n`;
}

export function insertQuote(text: string, ref: Reference, body: string) {
  const before = text.slice(0, ref.index);
  const after = text.slice(ref.index + ref.id.length);
  return before + (before && !before.endsWith("\n") ? "\n" : "") + quoteMessage(ref.id, body) + after;
}

export function messageBody(event: SessionEvent) {
  if (event.kind === "model_output") return extractAssistantFromModelOutput(event.payload).text;
  const p = (event.payload ?? {}) as Record<string, unknown>;
  if (event.kind === "user_message") return parseUserAttachments(String(p.content ?? p.text ?? "")).body;
  if (event.kind === "agent_report") return [p.summary, p.validation, p.blockers].filter(Boolean).join("\n");
  return (
    [p.text, p.message, p.output, p.reason, p.error, p.summary].find(
      (value): value is string => typeof value === "string" && !!value,
    ) ?? ""
  );
}

export function connectedSource(host: string) {
  return listConnections().find(
    (c) => c.instanceKey === host && !c.identityPending.getState() && c.client.getState() === "connected",
  );
}

export async function readMessage(current: Connection, { host, session_id, seq }: Reference) {
  const source = connectedSource(host) ?? current;
  const auth = source.client.getInitInfo();
  if (!auth || (await ownerKey(source)) !== host || source.client.getInitInfo() !== auth) {
    throw new Error("来源主机未连接，请先在当前工作台打开它，或在来源对话中复制引用");
  }
  const result = await source.client.call("session/historyAround", { session_id, seq, before: 0, after: 0 });
  if (source.client.getInitInfo() !== auth) throw new Error("来源连接已变化，请重新读取");
  const event = result.events.find((e) => e.seq === seq);
  if (!event || result.session_id !== session_id) throw new Error("来源主机未找到这条消息");
  return { source, auth, session_id, event, text: messageBody(event) };
}
