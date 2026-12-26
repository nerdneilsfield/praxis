import { createStore } from "zustand/vanilla";
import type { Connection } from "./connection";
import { RpcError } from "./client";
import type {
  DecisionAnswerParams,
  DecisionGetParams,
  QuestionAnswer,
} from "./types.generated";
import { decisionKey } from "../stores/app";

// Receipts survive removal of a pending card. Keep answer text in memory separately.
type Receipt = DecisionGetParams & {
  state:
    | "sending"
    | "unknown"
    | "retry"
    | "editing"
    | "confirmed"
    | "error"
    | "cancel";
  message: string;
  cancelTurn?: string;
};
const createReplies = () => createStore<Record<string, Receipt>>(() => ({}));
export const createDecisionSpace = () => ({
  replies: createReplies(),
  drafts: createStore<Record<string, QuestionAnswer[] | undefined>>(() => ({})),
  routes: new Set<Connection>(),
});

function pending(conn: Connection, key: string) {
  const item = conn.store.getState().decisions[key];
  return item && (!item.expires_at || item.expires_at > Date.now());
}

export function retryReply(conn: Connection, key: string) {
  const receipt = conn.replies.getState()[key];
  if (receipt?.state !== "retry" || !conn.canReply() || !pending(conn, key))
    return;
  conn.replies.setState({
    [key]: { ...receipt, state: "editing", message: "请核对草稿后重新提交。" },
  });
}

export function dismissReply(conn: Connection, key: string) {
  const next = { ...conn.replies.getState() };
  if (next[key]?.state !== "confirmed" && next[key]?.state !== "error") return;
  delete next[key];
  conn.replies.setState(next, true);
}

function resolved(conn: Connection, key: string, receipt: Receipt) {
  conn.replies.setState({ [key]: receipt });
  const space = conn.decisionSpace.getState();
  space.drafts.setState({ [key]: undefined });
  for (const route of space.routes) {
    route.store
      .getState()
      .removeDecision(receipt.session_id, receipt.decision_id);
  }
  conn.store
    .getState()
    .pushToast(receipt.state === "cancel" ? "warn" : "info", receipt.message);
}

export async function cancelOriginal(conn: Connection, key: string) {
  const receipt = conn.replies.getState()[key];
  if (receipt?.state !== "cancel" || !receipt.cancelTurn || !conn.canReply())
    return;
  const turn_id = receipt.cancelTurn;
  conn.replies.setState({
    [key]: {
      ...receipt,
      state: "sending",
      message: "已拒绝，正在请求取消原回合…",
    },
  });
  const result = await conn.client
    .call("turn/cancel", { session_id: receipt.session_id, turn_id })
    .catch(() => null);
  resolved(
    conn,
    key,
    result?.turn_id === turn_id
      ? { ...receipt, state: "confirmed", message: "已拒绝，已请求取消原回合" }
      : { ...receipt, message: "已拒绝，原回合取消未确认" },
  );
}

export async function checkReply(
  conn: Connection,
  { session_id, decision_id }: DecisionGetParams,
) {
  const target = { session_id, decision_id };
  const key = decisionKey(session_id, decision_id);
  const previous = conn.replies.getState()[key];
  if (
    !previous ||
    !["unknown", "retry", "editing"].includes(previous.state) ||
    !conn.canReply()
  )
    return;
  const record = await conn.client
    .call("decision/get", target)
    .catch(() => null);
  if (conn.replies.getState()[key] !== previous) return;
  const accepted = record?.resolution?.accepted;
  if (typeof accepted !== "boolean") {
    const retry =
      record &&
      record.resolution == null &&
      conn.canReply() &&
      pending(conn, key);
    conn.replies.setState({
      [key]: retry
        ? {
            ...previous,
            state: "retry",
            message: "主机暂无结果，原待办仍在。请核对下方草稿，手动重新提交。",
          }
        : {
            ...previous,
            state: "unknown",
            message: "回复未确认，请连接原主机核对决定记录。",
          },
    });
    return;
  }
  if (!accepted && previous.cancelTurn) {
    resolved(conn, key, {
      ...previous,
      state: "cancel",
      message: "主机记录为未接受，原回合尚未请求取消",
    });
    return;
  }
  resolved(conn, key, {
    ...target,
    state: "confirmed",
    message: accepted ? "主机记录为已接受" : "主机记录为未接受",
  });
}

export async function answerOn(
  conn: Connection,
  params: DecisionAnswerParams,
  cancelTurn?: string,
) {
  const { session_id, decision_id } = params;
  const key = decisionKey(session_id, decision_id);
  const previous = conn.replies.getState()[key];
  if (previous && previous.state !== "error" && previous.state !== "editing")
    return;
  if (!conn.canReply() || !pending(conn, key)) return;
  const target = { session_id, decision_id, cancelTurn };
  conn.replies.setState({
    [key]: { ...target, state: "sending", message: "正在提交…" },
  });
  let confirmed = false;
  try {
    confirmed = (await conn.client.call("decision/answer", params)).resolved;
  } catch (err) {
    if (err instanceof RpcError && err.dataCode !== "already_resolved") {
      conn.replies.setState({
        [key]: { ...target, state: "error", message: err.message },
      });
      return;
    }
  }
  if (!confirmed) {
    conn.replies.setState({
      [key]: {
        ...target,
        state: "unknown",
        message: "回复未确认，请核对决定记录。",
      },
    });
    return checkReply(conn, target);
  }
  if (cancelTurn && !params.accepted) {
    const receipt = {
      ...target,
      state: "cancel" as const,
      message: "已拒绝，原回合尚未请求取消",
    };
    conn.replies.setState({ [key]: receipt });
    if (conn.canReply()) return cancelOriginal(conn, key);
    return resolved(conn, key, receipt);
  }
  resolved(conn, key, {
    ...target,
    state: "confirmed",
    message: params.accepted ? "已批准/提交" : "已拒绝",
  });
}
