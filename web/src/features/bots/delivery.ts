import type { TurnDiffFile } from "../diff/DiffPanel";
import { RpcError, newClientMsgId } from "../../rpc/client";
import { sha256 } from "@noble/hashes/sha2.js";
import { bytesToHex } from "@noble/hashes/utils.js";

export type Source = { bot_id: string; source_key: string };
export const scopeNames = {
  send: "发送和跟进任务",
  steer: "引导指定回合",
  stop: "停止指定回合",
  review: "读取文件差异和工具输出，追加审阅意见",
  create: "在同一工作区创建 Chat",
};
export type Scope = keyof typeof scopeNames;
export const operationNames = {
  discover: "查询授权和当前回合",
  create: "创建 Chat",
  send: "发送任务",
  followup: "跟进任务",
  steer: "引导回合",
  stop: "停止回合",
  review: "提交审阅",
  status: "查询任务状态",
  result: "读取任务结果",
};
export type Operation = keyof typeof operationNames;
export type Target = { grant_id: string; target_key: string; session_id: string };
export type BoundTarget = Target & { target_version: number; scopes?: Scope[] | null };
export type Grant = Source & {
  grant_id: string;
  session_id: string;
  revoked: boolean;
  parent_grant?: string | null;
  scopes?: Scope[];
};
export type TaskReceipt = {
  status?: string;
  seq?: number;
  turn_id?: string | null;
  target_version?: number;
  review_required?: boolean;
  result?: string | null;
  result_truncated?: boolean;
  result_bytes?: number;
};
export type ReviewEvidence = {
  files: TurnDiffFile[] | null;
  tool_results_truncated: boolean;
  tool_results: Array<{
    seq: number;
    call_id: string | null;
    output: string | null;
    error: string | null;
    exit_code: number | null;
    timed_out: boolean | null;
    truncated: boolean | null;
  }>;
};
export type Delivery = {
  delivery_id: string;
  grant_id: string;
  op?: Operation;
  parent_id?: string | null;
  turn_id?: string | null;
  status: string;
  receipt?:
    | (TaskReceipt & {
        session_id?: string;
        working?: boolean;
        cancel_requested?: boolean;
        review_version?: number | null;
        scopes?: Scope[];
        child_grant_id?: string;
        delivery?: TaskReceipt;
        evidence?: ReviewEvidence;
        reviews?: {
          review_version?: number;
          text: string;
          actor: { role: string; bot_id?: string; session?: string; user?: string; device?: string };
          parent_id: string;
          turn_id?: string;
          delivery_id: string | null;
        }[];
      })
    | null;
};
export type Outbox = { targets: BoundTarget[]; deliveries: Delivery[] };

// Only the public fields needed by the peer cross the clipboard boundary.
export function sourceCard(bot_id: string, source_key: string) {
  return JSON.stringify({ bot_id, source_key });
}
export function targetCard({ bot_id, grant_id, session_id }: Grant, target_key: string) {
  return JSON.stringify({ bot_id, grant_id, session_id, target_key });
}

function validId(value: unknown): value is string {
  return typeof value === "string" && /^[\w-]+$/.test(value);
}
function validKey(value: unknown): value is string {
  return typeof value === "string" && /^[\w-]{43}$/.test(value);
}
export function parseSource(raw: string): Source | null {
  try {
    const { bot_id, source_key } = JSON.parse(raw);
    if (validId(bot_id) && validKey(source_key)) return { bot_id, source_key };
  } catch {
    /* Never echo clipboard contents. */
  }
  return null;
}
export function parseTarget(raw: string, bot: string): Target | null {
  try {
    const { bot_id, grant_id, session_id, target_key } = JSON.parse(raw);
    if (bot_id === bot && validId(grant_id) && validId(session_id) && validKey(target_key))
      return { grant_id, session_id, target_key };
  } catch {
    /* Never echo clipboard contents. */
  }
  return null;
}
export function fingerprint(key: string) {
  if (!validKey(key)) return "身份无效";
  const bytes = Uint8Array.from(atob(key.replaceAll("-", "+").replaceAll("_", "/")), (c) => c.charCodeAt(0));
  return bytesToHex(sha256(bytes).slice(0, 12)).match(/.{4}/g)!.join(" ");
}

const statuses: Record<string, string> = {
  unconfirmed: "尚未确认",
  queued: "已排队",
  retained: "待恢复",
  running: "执行中",
  waiting: "等待确认",
  finished: "已完成",
  failed: "失败",
  cancelled: "已取消",
  denied: "拒绝接收",
  conflict: "投递冲突",
  unknown: "结果未知",
  blocked: "当前回合暂不接受引导",
  stale: "目标已变化，请重新查询授权和当前回合",
  missing: "未找到原投递",
  revoked: "授权已撤销",
  oversized: "投递内容超限",
};

export type Action =
  | { op: "discover" | "create" }
  | { op: "send" | "followup"; text: string }
  | { op: "steer"; turn_id: string; text: string }
  | { op: "stop"; turn_id: string }
  | { op: "review"; parent_id: string; review_version: number; text: string }
  | { op: "status" | "result"; parent_id: string };

export function deliveryRequest(bot_id: string, grant_id: string, action: Action) {
  return { ...action, bot_id, grant_id, delivery_id: newClientMsgId() };
}

// Lists are newest first. Updating an older receipt must not revive an old turn.
export function targetSnapshot(target: BoundTarget, rows: Delivery[]) {
  const latest = rows.find(
    (row) =>
      row.grant_id === target.grant_id &&
      (row.op === "discover" ||
        row.status === "denied" ||
        row.status === "revoked" ||
        row.status === "stale" ||
        row.op === "stop"),
  );
  const receipt = latest?.receipt;
  const known =
    latest?.op === "discover" &&
    latest.status === "finished" &&
    !!receipt &&
    receipt.session_id === target.session_id &&
    receipt.target_version === target.target_version;
  const blocked = latest?.status === "denied" || latest?.status === "revoked" || latest?.status === "stale";
  return {
    scopes: blocked ? [] : known ? receipt.scopes : target.scopes,
    working: known ? receipt.working : undefined,
    turn: known && receipt.working ? receipt.turn_id : null,
  };
}

export function oversizedError(error: unknown) {
  return error instanceof RpcError && error.message === "oversized delivery";
}

export function needsReceiptRefresh({ status }: Pick<Delivery, "status">) {
  return ["unconfirmed", "queued", "running", "waiting", "retained"].includes(status);
}

export function deliveryStatus(row: Pick<Delivery, "status" | "receipt"> | Delivery) {
  if (row.receipt?.cancel_requested) return "已请求停止，请重新查询当前回合";
  if (row.receipt?.review_required) return "目标已改道，需人工复核";
  return statuses[row.status] ?? "状态未知";
}

export function resultLabel(receipt: TaskReceipt) {
  if (!receipt.result_truncated) return "查看结果";
  const size = receipt.result_bytes == null ? "" : `，原文 ${receipt.result_bytes} 字节`;
  return `结果已截断${size}，仅显示开头`;
}

export function recordDelivery(old: Outbox, row: Delivery): Outbox {
  const version = row.receipt?.target_version;
  return {
    targets: old.targets.map((t) =>
      t.grant_id === row.grant_id && version !== undefined && version > t.target_version
        ? { ...t, target_version: version }
        : t,
    ),
    deliveries: old.deliveries.some((d) => d.delivery_id === row.delivery_id)
      ? old.deliveries.map((d) => (d.delivery_id === row.delivery_id ? row : d))
      : [row, ...old.deliveries],
  };
}

export function reviewSubject(row: Delivery) {
  if (
    (row.op !== "status" && row.op !== "result") ||
    row.status !== "finished" ||
    !row.parent_id ||
    !row.receipt?.delivery?.turn_id ||
    row.receipt.review_version == null
  )
    return null;
  return { parent_id: row.parent_id, review_version: row.receipt.review_version };
}
