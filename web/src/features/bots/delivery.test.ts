import { expect, test } from "bun:test";
import { fingerprint, parseSource, parseTarget, sourceCard, targetCard, sendRequest } from "./delivery";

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
  const first = sendRequest("b", "g", " task\n");
  expect(first).toEqual({
    op: "send",
    bot_id: "b",
    grant_id: "g",
    delivery_id: expect.any(String),
    text: " task\n",
  });
  expect(sendRequest("b", "g", first.text, first)).toBe(first);
  expect(sendRequest("b", "g", first.text).delivery_id).not.toBe(first.delivery_id);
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
