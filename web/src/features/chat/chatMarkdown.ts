import type { SessionEvent } from "../../rpc/types.generated";

export function messageSender(from: unknown, name: unknown) {
  if (typeof from !== "string" || !from) return undefined;
  if (from === "auto") return "自动继续";
  const label = from.startsWith("schedule:") ? "定时任务"
    : from.startsWith("watch:") ? "订阅通知"
    : from.startsWith("job:") ? "后台任务"
    : from.startsWith("remote:") ? "远程 Agent" : "Agent";
  const who = typeof name === "string" && name.trim() ? name.trim() : from.slice(from.indexOf(":") + 1).slice(0, 8);
  return `${label} · ${who}`;
}

export function extractAssistantFromModelOutput(payload: unknown): {
  text: string;
  reasoning: string;
} {
  const textParts: string[] = [];
  const reasoningParts: string[] = [];
  const items = Array.isArray(payload)
    ? payload
    : payload &&
        typeof payload === "object" &&
        Array.isArray((payload as Record<string, unknown>).output)
      ? ((payload as Record<string, unknown>).output as unknown[])
      : null;

  if (items) {
    for (const item of items) {
      if (!item || typeof item !== "object") continue;
      const obj = item as Record<string, unknown>;
      if (Array.isArray(obj.reasoning_content)) {
        for (const rc of obj.reasoning_content) {
          if (typeof rc === "string" && rc) reasoningParts.push(rc);
        }
      } else if (typeof obj.reasoning_content === "string" && obj.reasoning_content) {
        reasoningParts.push(obj.reasoning_content);
      }

      if (obj.type === "message" && Array.isArray(obj.content)) {
        for (const part of obj.content) {
          if (part && typeof part === "object") {
            const p = part as Record<string, unknown>;
            if (typeof p.text === "string" && p.text) textParts.push(p.text);
          }
        }
      } else if (obj.type === "reasoning") {
        if (typeof obj.text === "string" && obj.text) reasoningParts.push(obj.text);
        if (Array.isArray(obj.summary)) {
          for (const s of obj.summary) {
            if (
              s &&
              typeof s === "object" &&
              typeof (s as Record<string, unknown>).text === "string"
            ) {
              reasoningParts.push(String((s as Record<string, unknown>).text));
            }
          }
        }
      }
    }
  } else if (
    payload &&
    typeof payload === "object" &&
    typeof (payload as Record<string, unknown>).text === "string"
  ) {
    textParts.push(String((payload as Record<string, unknown>).text));
  }
  return {
    text: textParts.join("\n"),
    reasoning: reasoningParts.join("\n").trim(),
  };
}

interface ParsedUserAttachment {
  name: string;
  size: string;
  path: string;
}

export function parseUserAttachments(text: string): {
  body: string;
  attachments: ParsedUserAttachment[];
} {
  const trimmed = text.replace(/\s+$/, "");
  const marker = "[已上传附件]\n";
  let startIdx = -1;
  if (trimmed.startsWith(marker)) {
    startIdx = 0;
  } else {
    const nlIdx = trimmed.lastIndexOf(`\n${marker}`);
    if (nlIdx >= 0) {
      startIdx = nlIdx + 1;
    }
  }
  if (startIdx < 0) return { body: text, attachments: [] };

  const tail = trimmed.slice(startIdx + marker.length);
  const lines = tail.split("\n").filter((l) => l.length > 0);
  if (lines.length === 0) return { body: text, attachments: [] };

  const attachments: ParsedUserAttachment[] = [];
  for (const line of lines) {
    const m = /^- (.+) \(([^()]+)\): (.+)$/.exec(line);
    if (!m) return { body: text, attachments: [] };
    attachments.push({ name: m[1], size: m[2], path: m[3] });
  }

  const body = trimmed.slice(0, startIdx).replace(/\n+$/, "");
  return { body, attachments };
}

export type ChatMessage =
  | { kind: "user"; seq: number; text: string; sender?: string; images: { name?: string }[] }
  | { kind: "assistant"; seq: number; text: string };

function messageBody(message: ChatMessage): string {
  if (message.kind === "assistant") return message.text;
  const { body, attachments } = parseUserAttachments(message.text);
  const names = [...attachments.map(a => a.name), ...message.images.map(img => img.name || "图片")];
  if (!names.length) return body;
  return [body, "附件\n\n" + names.map(name => "- " + name.replace(/[\\`*_\[\]<>]/g, "\\$&")).join("\n")]
    .filter(Boolean).join("\n\n");
}

export function chatMarkdown(messages: ChatMessage[], single = false): string {
  return messages.map(m => {
    const body = messageBody(m);
    return single ? body : `## ${m.kind === "user" ? m.sender ?? "用户" : "助手"}\n\n${body}`;
  }).join("\n\n");
}

// Keep only conversation text between pages, including when model_output and
// its matching turn_finished fall on opposite sides of a page boundary.
export async function readChatMessages(
  readPage: (after: number, limit: number) => Promise<SessionEvent[]>,
): Promise<ChatMessage[]> {
  const messages: ChatMessage[] = [];
  let after = 0;
  let assistantTurn: string | undefined;
  const limit = 200;
  for (;;) {
    const events = await readPage(after, limit);
    for (const ev of events) {
      const p = (ev.payload ?? {}) as Record<string, unknown>;
      if (ev.kind === "user_message") {
        const images = Array.isArray(p.images) ? p.images.map(img => ({ name: img?.name })) : [];
        messages.push({ kind: "user", seq: ev.seq, sender: messageSender(p.from, p.from_name), text: String(p.content ?? p.text ?? ""), images });
        assistantTurn = undefined;
      } else if (ev.kind === "model_output" || ev.kind === "turn_finished") {
        const text = ev.kind === "model_output"
          ? extractAssistantFromModelOutput(ev.payload).text
          : typeof p.text === "string" ? p.text : "";
        if (!text.trim()) continue;
        if (ev.kind === "turn_finished" && assistantTurn === ev.turn_id && messages.at(-1)?.text.trim() === text.trim()) continue;
        messages.push({ kind: "assistant", seq: ev.seq, text });
        assistantTurn = ev.turn_id;
      }
    }
    if (events.length < limit) return messages;
    after = events[events.length - 1].seq;
  }
}

export function downloadChat(sessionId: string, messages: ChatMessage[], single = false) {
  downloadMarkdown(chatMarkdown(messages, single), `praxis-${sessionId.slice(0, 8)}-${single ? messages[0].seq : "chat"}.md`);
}

export function downloadMarkdown(markdown: string, filename: string) {
  const blob = new Blob([markdown], { type: "text/markdown;charset=utf-8" });
  const link = document.createElement("a");
  link.href = URL.createObjectURL(blob);
  link.download = filename;
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 1000);
}
