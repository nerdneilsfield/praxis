import type { WsRpcClient } from "../../rpc/client";
import type { ScheduleInfo, SessionSummary } from "../../rpc/types.generated";

type BotTarget = Pick<SessionSummary, "session_id" | "bot_scope">;
type Draft = Pick<ScheduleInfo, "kind" | "spec" | "prompt">;
type ScheduleExtras = { purpose?: string; version?: number };

export function isSystemSchedule(row: Pick<ScheduleInfo, "created_by"> & ScheduleExtras) {
  return row.purpose === "quota_park" || row.created_by === "quota-park";
}

function scheduleFields(row: ScheduleInfo & ScheduleExtras) {
  return row.version === undefined ? {} : { version: row.version };
}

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
      return schedules.filter((row) => !isSystemSchedule(row)).map(owned);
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
    async update(row: ScheduleInfo, patch: Partial<Draft>) {
      return owned(
        await client.call("schedule/update", {
          caller: session_id,
          id: owned(row).id,
          version: row.version,
          ...(patch.kind === undefined ? {} : { kind: patch.kind }),
          ...(patch.spec === undefined ? {} : { spec: patch.spec.trim() }),
          ...(patch.prompt === undefined ? {} : { prompt: patch.prompt.trim() }),
        }),
      );
    },
    async remove(row: ScheduleInfo) {
      if (isSystemSchedule(row)) {
        throw new Error("限流恢复任务由额度恢复流程管理，不能作为普通计划移除。");
      }
      // remove accepts only the schedule ID, caller and expected version. Check
      // the target even when this Bot is the creator of a different session's schedule.
      await client.call("schedule/remove", {
        id: owned(row).id,
        caller: session_id,
        ...scheduleFields(row),
      });
    },
  };
}
