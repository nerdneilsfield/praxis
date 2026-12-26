import { expect, test } from "bun:test";
import {
  fingerprint,
  parseSource,
  parseTarget,
  sourceCard,
  targetCard,
  deliveryRequest,
  needsReceiptRefresh,
  targetSnapshot,
  reviewSubject,
} from "./delivery";

const sender = "A".repeat(43);
const receiver = "B".repeat(42) + "A";
const grant = {
  bot_id: "b",
  source_key: sender,
  grant_id: "g",
  session_id: "c",
  revoked: false,
  private_key: "never-share",
};

test("pairing cards transfer only public fields and bind the intended Bot", () => {
  const source = sourceCard("b", sender);
  expect(parseSource(source)).toEqual({ bot_id: "b", source_key: sender });
  const card = targetCard(grant, receiver);
  expect(JSON.parse(card)).toEqual({ bot_id: "b", grant_id: "g", session_id: "c", target_key: receiver });
  expect(parseTarget(card, "other")).toBeNull();
  expect(parseTarget(card, "b")).toEqual({ grant_id: "g", session_id: "c", target_key: receiver });
  expect(fingerprint(sender)).toBe("6668 7aad f862 bd77 6c8f c18b");
  expect(fingerprint(receiver)).not.toBe(fingerprint(sender));
});

test("pasted data cannot override the operation, destination or address", () => {
  const raw = JSON.stringify({
    ...grant,
    op: "send",
    text: "unexpected",
    target_key: receiver,
    address: "no",
  });
  expect(parseSource(raw)).toEqual({ bot_id: "b", source_key: sender });
  expect(parseTarget(raw, "b")).toEqual({ grant_id: "g", session_id: "c", target_key: receiver });
  expect(parseSource("not JSON")).toBeNull();
  expect(parseTarget(sourceCard("b", sender), "b")).toBeNull();
  expect(parseSource(sourceCard("b", "invalid"))).toBeNull();
});

test("separate intentional sends have distinct IDs and preserve the exact task", () => {
  const first = deliveryRequest("b", "g", { op: "send", text: " task\n" });
  expect(first).toEqual({
    op: "send",
    bot_id: "b",
    grant_id: "g",
    delivery_id: expect.any(String),
    text: " task\n",
  });
  expect(deliveryRequest("b", "g", { op: "send", text: " task\n" }).delivery_id).not.toBe(first.delivery_id);
});

import { RpcError } from "../../rpc/client";
import { deliveryStatus, recordDelivery, resultLabel, oversizedError } from "./delivery";

test("改道保留须人工复核，单条回执仅推进对应目标版本且不产生新投递", () => {
  const target = { grant_id: "g", target_key: receiver, session_id: "c", target_version: 0 };
  const row = {
    grant_id: "g",
    delivery_id: "d",
    status: "retained",
    receipt: { review_required: true, target_version: 2 },
  };
  const old = {
    targets: [target, { ...target, grant_id: "other" }],
    deliveries: [{ ...row, status: "queued" }],
  };
  expect(deliveryStatus(row)).toContain("人工复核");
  expect(deliveryStatus({ ...row, receipt: { review_required: false } })).toBe("待恢复");
  const next = recordDelivery(old, row);
  expect(next.targets.map((t) => t.target_version)).toEqual([2, 0]);
  expect(next.deliveries).toEqual([row]);
  expect(
    recordDelivery(next, { ...row, delivery_id: "older", receipt: { target_version: 1 } }).targets,
  ).toEqual(next.targets);
});

test("截断回执保留完成状态和原始字节数", () => {
  const receipt = { result: "部分", result_truncated: true, result_bytes: 123456 };
  expect(deliveryStatus({ grant_id: "g", delivery_id: "d", status: "finished", receipt })).toBe("已完成");
  expect(resultLabel(receipt)).toBe("结果已截断，原文 123456 字节，仅显示开头");
  expect(resultLabel({ result: "完整" })).toBe("查看结果");
});

test("区分明确超限拒绝、未确认的网络错误和后台超限终态", () => {
  expect(oversizedError(new RpcError("oversized delivery", -32000))).toBe(true);
  expect(oversizedError(new Error("timeout"))).toBe(false);
  expect(deliveryStatus({ grant_id: "g", delivery_id: "d", status: "oversized" })).toBe("投递内容超限");
});

test("跨机操作仅携带指定回合或原投递，读结果不会再次发送任务", () => {
  expect(deliveryRequest("b", "g", { op: "stop", turn_id: "t1" })).toEqual({
    op: "stop",
    bot_id: "b",
    grant_id: "g",
    turn_id: "t1",
    delivery_id: expect.any(String),
  });
  expect(deliveryRequest("b", "g", { op: "result", parent_id: "d1" })).toEqual({
    op: "result",
    bot_id: "b",
    grant_id: "g",
    parent_id: "d1",
    delivery_id: expect.any(String),
  });
});

test("同名 Chat 按授权隔离，刷新旧回执不会让过期回合重新可控", () => {
  const target = { grant_id: "g", target_key: receiver, session_id: "same", target_version: 2 };
  const first = {
    delivery_id: "one",
    grant_id: "g",
    op: "discover" as const,
    status: "finished",
    receipt: {
      working: true,
      turn_id: "t1",
      session_id: "same",
      target_version: 2,
      scopes: ["stop" as const],
    },
  };
  const second = { ...first, delivery_id: "two", receipt: { ...first.receipt, turn_id: "t2" } };
  const other = { ...first, delivery_id: "three", grant_id: "other" };
  const rows = recordDelivery({ targets: [target], deliveries: [other, second, first] }, first).deliveries;
  expect(targetSnapshot(target, rows).turn).toBe("t2");
  expect(targetSnapshot({ ...target, target_version: 3 }, rows).turn).toBeNull();
  expect(targetSnapshot(target, [{ ...second, status: "revoked" }, first]).scopes).toEqual([]);
  expect(targetSnapshot(target, [{ ...second, status: "unconfirmed" }, first]).turn).toBeNull();
});

test("审阅只引用状态或结果回执中的原任务与差异版本", () => {
  const row = {
    delivery_id: "query",
    grant_id: "g",
    parent_id: "task",
    status: "finished",
    op: "result" as const,
    receipt: { delivery: { turn_id: "t" }, target_version: 7, review_version: 93 },
  };
  expect(reviewSubject(row)).toEqual({ parent_id: "task", review_version: 93 });
  expect(
    reviewSubject({ ...row, op: "status", receipt: { ...row.receipt, review_version: null } }),
  ).toBeNull();
  expect(reviewSubject({ ...row, op: "review" })).toBeNull();
  expect(reviewSubject({ ...row, status: "stale" })).toBeNull();
  expect(deliveryStatus({ status: "finished", receipt: { cancel_requested: true } })).toContain("已请求停止");
});


test("pending receipts keep refreshing through approval and recovery until terminal", () => {
  for (const status of ["unconfirmed", "queued", "waiting", "retained", "running"]) {
    expect(needsReceiptRefresh({ status })).toBe(true);
  }
  for (const status of ["finished", "cancelled", "failed", "revoked"]) {
    expect(needsReceiptRefresh({ status })).toBe(false);
  }
});
