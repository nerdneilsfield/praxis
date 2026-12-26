import { expect, test } from "bun:test";
import type { SessionSummary } from "../../rpc/types.generated";
import { targetsFor, taskDraft, needsAttention, status } from "./botModel";

const chat = { session_id: "a", workspace: "/project", name: "同名", state: "idle" } as SessionSummary;
const other = { ...chat, session_id: "b", workspace: "/tree" };
const bot = { ...chat, session_id: "bot", bot_scope: "workspace", bot_instructions: "" } as const;

test("同名 Chat 按实际目录筛选，排除归档、子会话和其他 Bot", () => {
  const chats = [
    chat,
    other,
    { ...bot, session_id: "other" },
    { ...chat, archived_at: 1 },
    { ...chat, parent: "p" },
  ];
  expect(targetsFor(bot, chats)).toEqual([chat]);
  expect(targetsFor({ ...bot, bot_scope: "global" }, chats)).toEqual([chat, other]);
  const draft = taskDraft([other], false, "核对结果");
  expect(draft).toContain("不派活");
  expect(draft).toContain('"session_id": "b"');
  expect(draft).not.toContain(chat.workspace);
});

test("等待确认优先于运行状态，未读和失败均需关注", () => {
  const running = { ...bot, state: "running" } as const;
  expect(needsAttention(running)).toBe(false);
  expect(status({ ...running, waiting: true })).toBe("等你确认");
  expect(needsAttention({ ...bot, unread_count: 2 })).toBe(true);
  expect(needsAttention({ ...bot, failed: true })).toBe(true);
});
