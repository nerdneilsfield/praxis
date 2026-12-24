import { expect, test } from "bun:test";
import { chatMarkdown, readChatMessages } from "./chatMarkdown";
import type { SessionEvent } from "../../rpc/types.generated";

test("single message keeps Markdown source and only the names of attachments", () => {
  const source = "公式 \\(x^2\\)\n\n```js\na()\n```";
  const text = source + "\n\n[已上传附件]\n- 报告.pdf (2 KB): /private/path/file";
  const md = chatMarkdown([{ kind: "user", seq: 42, text, images: [{ name: "图.png" }] }], true);
  expect(md).toBe(source + "\n\n附件\n\n- 报告.pdf\n- 图.png");
});

test("full export follows sparse seq and deduplicates only the final echo across pages", async () => {
  const event = (seq: number, kind: string, payload: unknown): SessionEvent =>
    ({ seq, cursor: seq + 100, kind, payload, turn_id: "turn1" });
  const calls: number[] = [];
  const messages = await readChatMessages(async (after, limit) => {
    calls.push(after);
    if (after) return [
      event(after + 1, "turn_finished", { text: "回答" }),
      event(after + 2, "user_message", { content: "再来一次" }),
      { ...event(after + 3, "turn_finished", { text: "回答" }), turn_id: "turn2" },
    ];
    return [
      event(1, "user_message", { content: "问题" }),
      ...Array.from({ length: limit - 2 }, (_, i) => event(i + 2, "execution_finished", { output: "工具内容" })),
      event(999, "model_output", [{ type: "message", reasoning_content: "思考", content: [{ text: "回答" }] }]),
    ];
  });
  expect(calls).toEqual([0, 999]);
  expect(chatMarkdown(messages)).toBe("## 用户\n\n问题\n\n## 助手\n\n回答\n\n## 用户\n\n再来一次\n\n## 助手\n\n回答");
});

test("assistant Markdown keeps leading indentation in model and final-only messages", async () => {
  const text = "    print(42)\n    print(43)\n";
  const messages = await readChatMessages(async () => [
    { kind: "model_output", seq: 1, cursor: 1, turn_id: "1", payload: [{ type: "message", content: [{ text }] }] },
    { kind: "turn_finished", seq: 2, cursor: 2, turn_id: "1", payload: { text: text.trim() } },
    { kind: "turn_finished", seq: 3, cursor: 3, turn_id: "2", payload: { text } },
  ]);
  expect(messages.map(m => chatMarkdown([m], true))).toEqual([text, text]);
});
