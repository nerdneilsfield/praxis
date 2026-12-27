import { expect, mock, test } from "bun:test";
import type { ScheduleInfo } from "../../rpc/types.generated";
import { botSchedulesApi } from "./BotSchedulesApi";

const bot = { session_id: "bot-a", bot_scope: "workspace", workspace: "/shared" } as const;
const task: ScheduleInfo = {
  id: "task-a",
  session_id: bot.session_id,
  prompt: "检查构建",
  kind: "every",
  spec: "30m",
  next_at: 100,
  created_at: 1,
};

test("拒绝无范围、空 ID 和相对目标，不发起全局查询", () => {
  const call = mock(async () => {
    throw new Error("unexpected RPC");
  });
  for (const session_id of ["", " ", " bot-a", "parent"]) {
    expect(botSchedulesApi({ call }, { ...bot, session_id })).toBeNull();
  }
  expect(botSchedulesApi({ call }, { session_id: "chat" })).toBeNull();
  expect(call).not.toHaveBeenCalled();
});

test("同工作区切换 Bot 后，列表、运行记录和写入仍绑定各自会话", async () => {
  const call = mock(async (method: string, params?: unknown): Promise<any> => {
    const row = { ...task, session_id: (params as typeof bot).session_id };
    if (method === "schedule/list") return { schedules: [row] };
    if (method === "schedule/runs") return { items: [row] };
    return row;
  });
  const a = botSchedulesApi({ call }, bot)!;
  const b = botSchedulesApi({ call }, { ...bot, session_id: "bot-b" })!;
  const [row] = await a.list();
  expect((await b.runs())[0].session_id).toBe("bot-b");
  for (const kind of ["at", "every", "cron"] as const) {
    await b.add({ ...task, kind, spec: " 30m ", prompt: " 检查构建 " });
    expect(call).toHaveBeenLastCalledWith("schedule/add", {
      session_id: "bot-b",
      caller: "bot-b",
      client_msg_id: expect.any(String),
      kind,
      spec: "30m",
      prompt: "检查构建",
    });
  }
  await a.remove(row);
  expect(call).toHaveBeenCalledWith("schedule/list", { session_id: "bot-a", caller: "bot-a" });
  expect(call).toHaveBeenCalledWith("schedule/runs", { session_id: "bot-b", caller: "bot-b", limit: 10 });
  expect(call).toHaveBeenLastCalledWith("schedule/remove", { id: task.id, caller: "bot-a" });
});

test("全局 Bot 也拒绝混入的其他会话任务，即使是创建者也不移除", async () => {
  const other = { ...task, id: "task-b", session_id: "bot-b", created_by: bot.session_id };
  const call = mock(async (): Promise<any> => ({ ...other, schedules: [task, other], items: [other] }));
  const api = botSchedulesApi({ call }, { ...bot, bot_scope: "global" })!;
  await expect(api.list()).rejects.toThrow("归属");
  await expect(api.runs()).rejects.toThrow("归属");
  await expect(api.add(task)).rejects.toThrow("归属");
  await expect(api.remove(other)).rejects.toThrow("归属");
  expect(call).toHaveBeenCalledTimes(3);
});

test("系统 quota-park 不进入普通计划列表，也不能经普通移除删除", async () => {
  const park = {
    ...task,
    id: "park-a",
    purpose: "quota_park",
    created_by: "quota-park",
    version: 3,
  };
  const call = mock(async (method: string): Promise<any> => {
    if (method === "schedule/list") return { schedules: [task, park] };
    throw new Error("unexpected RPC");
  });
  const api = botSchedulesApi({ call }, bot)!;
  const rows = await api.list();
  expect(rows.map((row) => row.id)).toEqual(["task-a"]);
  await expect(api.remove(park as unknown as ScheduleInfo)).rejects.toThrow("限流恢复");
  expect(call).toHaveBeenCalledTimes(1);
});

test("更新与移除携带版本号，过期版本由服务端冲突校验", async () => {
  const row = { ...task, version: 7 } as ScheduleInfo;
  const call = mock(async (method: string): Promise<any> =>
    method === "schedule/update" ? { ...row, version: 8, prompt: "新指令" } : {},
  );
  const api = botSchedulesApi({ call }, bot)!;
  await api.update(row, { ...row, prompt: " 新指令 " });
  expect(call).toHaveBeenLastCalledWith("schedule/update", {
    caller: "bot-a",
    id: "task-a",
    version: 7,
    client_msg_id: expect.any(String),
    prompt: "新指令",
  });
  await api.remove(row);
  expect(call).toHaveBeenLastCalledWith("schedule/remove", {
    id: "task-a",
    caller: "bot-a",
    version: 7,
  });
});

test("已落库的计划丢失回执时，同一提交沿用 ID，确认后新建会分配新 ID", async () => {
  const ids: string[] = [];
  const call = mock(async (_method: string, params: any): Promise<any> => {
    ids.push(params.client_msg_id);
    if (ids.length === 1) throw new Error("WebSocket closed");
    return task;
  });
  const api = botSchedulesApi({ call }, bot)!;
  await expect(api.add(task)).rejects.toThrow("WebSocket closed");
  await api.add(task);
  await api.add(task);
  expect(ids[0]).toBeTruthy();
  expect(ids[1]).toBe(ids[0]);
  expect(ids[2]).not.toBe(ids[0]);
});
