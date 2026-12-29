import { useEffect, useState } from "react";
import { useStore } from "zustand";
import type { Connection } from "../../rpc/connection";
import type { QuestionAnswer } from "../../rpc/types.generated";
import { decisionKey, type PendingDecisionItem } from "../../stores/app";

export const KIND_LABELS: Record<string, string> = {
  write: "文件写入确认",
  undo: "撤销改动确认",
  auto: "自主运行确认",
  escalate: "沙箱外越权执行确认",
  question: "需要人工回答",
  acp_permission: "ACP 权限确认",
};

export function useDecision(
  conn: Connection,
  item: PendingDecisionItem,
  refresh?: () => void,
) {
  const key = decisionKey(item.session_id, item.decision_id);
  const { replies, drafts } = useStore(conn.decisionSpace);
  const identifying = useStore(conn.identityPending);
  const reply = useStore(replies, (state) => state[key]);
  const online = useStore(
    conn.store,
    (state) => state.connectionState === "connected",
  );
  const submitting =
    !online ||
    identifying ||
    Boolean(reply && reply.state !== "error" && reply.state !== "editing");
  const error =
    reply?.state === "unknown" ||
    reply?.state === "retry" ||
    reply?.state === "editing" ||
    reply?.state === "error"
      ? reply.message
      : null;
  const [nowMs, setNowMs] = useState(() => Date.now());

  // State per question for `kind === "question"` (choice / text / form)
  const questions = item.questions ?? [];
  const isPlan = questions[0]?.id === "plan_execution" && questions[1]?.id === "plan_permissions";
  const [defaults] = useState<QuestionAnswer[]>(() =>
    questions.map((q) => {
      if (isPlan && q.id === "plan_permissions" && q.options?.length) {
        return { choices: [q.options[0].label] };
      }
      if (q.type === "form" && q.fields) {
        const vals: Record<string, unknown> = {};
        for (const f of q.fields) {
          if (f.default !== undefined) vals[f.name] = f.default;
          else if (f.type === "select" && f.options?.length)
            vals[f.name] = f.options[0];
          else vals[f.name] = "";
        }
        return { choices: [], values: vals };
      }
      return { choices: [], text: "" };
    }),
  );

  const answers = useStore(drafts, (state) => state[key]) ?? defaults;
  const setAnswers = (next: QuestionAnswer[]) =>
    drafts.setState({ [key]: next });

  useEffect(() => {
    if (!item.expires_at) return;
    const t = setInterval(() => setNowMs(Date.now()), 500);
    return () => clearInterval(t);
  }, [item.expires_at]);

  const remainingSecs = item.expires_at
    ? Math.max(0, Math.ceil((item.expires_at - nowMs) / 1000))
    : null;

  const timeoutAction = item.on_timeout === "accept" ? "到期允许" : item.on_timeout === "deny" ? "到期拒绝" : "";
  const countdown = remainingSecs === null ? null : !online ? "离线，状态待核实"
    : remainingSecs === 0 ? "已到期，等待主机确认"
    : [`${remainingSecs} 秒`, timeoutAction].filter(Boolean).join(" · ");

  const submitAnswer = async (
    accepted: boolean,
    alsoCancel = false,
    remember = false,
  ) => {
    const normalizedAnswers =
      accepted && item.kind === "question" && questions.length > 0
        ? answers.map((a, idx) => {
            const q = questions[idx];
            if (q?.type === "form" && q.fields) {
              const rawVals = { ...(a.values ?? {}) };
              for (const f of q.fields) {
                if (
                  f.type === "number" &&
                  typeof rawVals[f.name] === "string"
                ) {
                  const s = String(rawVals[f.name]).trim();
                  rawVals[f.name] = s === "" ? null : Number(s);
                }
              }
              return { choices: [], values: rawVals };
            }
            return {
              choices: a.choices ?? [],
              text: a.text?.trim() ? a.text : null,
            };
          })
        : undefined;

    await conn.answer(
      {
        session_id: item.session_id,
        decision_id: item.decision_id,
        accepted,
        ...(remember && { remember }),
        answers: normalizedAnswers,
      },
      alsoCancel ? (item.turn_id ?? undefined) : undefined,
    );
    if (conn.replies.getState()[key]?.state === "confirmed") refresh?.();
  };

  return {
    questions,
    isPlan,
    answers,
    setAnswers,
    countdown,
    submitting,
    submitAnswer,
    error,
  };
}
