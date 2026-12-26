import type { WsRpcClient } from "../../rpc/client";
import type { ScheduleInfo, SessionSummary } from "../../rpc/types.generated";

type BotTarget = Pick<SessionSummary, "session_id" | "bot_scope">;
type Draft = Pick<ScheduleInfo, "kind" | "spec" | "prompt">;

export function botSchedulesApi(client: Pick<WsRpcClient, "call">, bot: BotTarget) {
  const { session_id, bot_scope } = bot;
  // Empty filters list every session. "parent" is a special RPC target.
  if (!bot_scope || !session_id.trim() || session_id !== session_id.trim() || session_id === "parent")
    return null;
  const target = { session_id, caller: session_id };
  function owned<T extends { session_id: string }>(row: T) {
    if (row.session_id !== session_id) throw new Error("任务归属与当前 Bot 不符，已停止操作。");
    return row;
  }
  return {
    async list() {
      const { schedules } = await client.call("schedule/list", target);
      return schedules.map(owned);
    },
    async runs() {
      const { items } = await client.call("schedule/runs", { ...target, limit: 10 });
      return items.map(owned);
    },
    async add({ kind, spec, prompt }: Draft) {
      return owned(
        await client.call("schedule/add", { ...target, kind, spec: spec.trim(), prompt: prompt.trim() }),
      );
    },
    async remove(row: ScheduleInfo) {
      // remove accepts only the schedule ID and caller. Check the target even
      // when this Bot is the creator of a different session's schedule.
      await client.call("schedule/remove", { id: owned(row).id, caller: session_id });
    },
  };
}
