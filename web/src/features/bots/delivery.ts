import { RpcError, newClientMsgId } from "../../rpc/client";
import { sha256 } from "@noble/hashes/sha2.js";
import { bytesToHex } from "@noble/hashes/utils.js";

export type Source = { bot_id: string; source_key: string };
export type Target = { grant_id: string; target_key: string; session_id: string };
export type Grant = Source & { grant_id: string; session_id: string; revoked: boolean };
export type Delivery = {
  delivery_id: string;
  grant_id: string;
  status: string;
  receipt?: {
    seq?: number;
    turn_id?: string;
    target_version?: number;
    review_required?: boolean;
    result?: string | null;
    result_truncated?: boolean;
    result_bytes?: number;
  } | null;
};
export type Outbox = { targets: (Target & { target_version: number })[]; deliveries: Delivery[] };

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
  revoked: "授权已撤销",
  oversized: "投递内容超限",
};

type SendRequest = { op: "send"; bot_id: string; grant_id: string; text: string; delivery_id: string };
export function sendRequest(
  bot_id: string,
  grant_id: string,
  text: string,
  pending?: SendRequest,
): SendRequest {
  if (pending) return pending;
  return { op: "send", bot_id, grant_id, text, delivery_id: newClientMsgId() };
}

export function oversizedError(error: unknown) {
  return error instanceof RpcError && error.message === "oversized delivery";
}

export function deliveryStatus(row: Delivery) {
  if (row.receipt?.review_required) return "目标已改道，需人工复核";
  return statuses[row.status] ?? "状态未知";
}

export function resultLabel(receipt: NonNullable<Delivery["receipt"]>) {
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
    deliveries: [row, ...old.deliveries.filter((d) => d.delivery_id !== row.delivery_id)],
  };
}
