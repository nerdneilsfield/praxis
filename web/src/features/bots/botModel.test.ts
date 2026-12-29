import { expect, test } from "bun:test";
import type { SessionSummary } from "../../rpc/types.generated";
import {
  activeBots,
  defaultSetup,
  nextLocalHour,
  roles,
  scheduleSpec,
  taskPrompt,
  targetsFor,
  taskDraft,
  needsAttention,
  status,
} from "./botModel";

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

test("全部 Bot 跨工作区按置顶和最近回复排序，范围按完整路径匹配", () => {
  const global = { ...bot, session_id: "global", bot_scope: "global" as const, last_activity_at: 8 };
  const peer = { ...bot, session_id: "peer", workspace: "/other/project", last_activity_at: 10 };
  const bots = [global, bot, peer, { ...bot, archived_at: 1 }];
  expect(activeBots(bots, [], "")).toEqual([peer, global, bot]);
  expect(activeBots(bots, ["bot"], "")).toEqual([bot, peer, global]);
  expect(activeBots(bots, [], "/project")).toEqual([bot]);
  expect(activeBots(bots, [], "global")).toEqual([global]);
});

test("等待确认优先于运行状态，未读和失败均需关注", () => {
  const running = { ...bot, state: "running" } as const;
  expect(needsAttention(running)).toBe(false);
  expect(status({ ...running, waiting: true })).toBe("等你确认");
  expect(needsAttention({ ...bot, unread_count: 2 })).toBe(true);
  expect(needsAttention({ ...bot, failed: true })).toBe(true);
});

test("模板提供可编辑的任务和交付要求，存草稿与立即执行不会创建定时任务", () => {
  expect(new Set(roles.map((r) => r.name)).size).toBe(roles.length);
  for (const role of roles) {
    const task = { ...defaultSetup, ...role, sources: [chat.session_id, other.session_id] };
    const prompt = taskPrompt(task);
    expect(prompt).toContain(role.firstTask);
    expect(prompt).toContain(role.output);
    expect(prompt).toContain('["a","b"]');
    expect(scheduleSpec(task)).toBeNull();
  }
  expect(scheduleSpec({ ...defaultSetup, cadence: "now" })).toBeNull();
  expect(scheduleSpec({ ...defaultSetup, cadence: "weekdays", time: "08:05" })).toEqual({
    kind: "cron",
    spec: "5 8 * * 1-5",
  });
  expect(scheduleSpec({ ...defaultSetup, cadence: "weekly", weekday: 0 })).toEqual({
    kind: "cron",
    spec: "0 9 * * 0",
  });
  expect(scheduleSpec({ ...defaultSetup, cadence: "every", interval: "30m" })).toEqual({
    kind: "every",
    spec: "30m",
  });
});

test("指定时间按本地时区跨日，空白或过期时间不能先创建 Bot", () => {
  expect(() => scheduleSpec({ ...defaultSetup, cadence: "daily", time: "" })).toThrow("主机时间");
  expect(() => scheduleSpec({ ...defaultSetup, cadence: "every", interval: " " })).toThrow("执行间隔");
  expect(nextLocalHour(new Date(2026, 11, 31, 23, 36))).toBe("2027-01-01T00:00");
  for (const date of ["", "2020-01-01T00:00"])
    expect(() => scheduleSpec({ ...defaultSetup, cadence: "at", date })).toThrow("将来");
});
