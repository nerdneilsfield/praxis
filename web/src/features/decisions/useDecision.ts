import { useEffect, useState } from "react";
import { rpc } from "../../rpc/connection";
import { RpcError } from "../../rpc/client";
import type { QuestionAnswer } from "../../rpc/types.generated";
import { useAppStore, type PendingDecisionItem } from "../../stores/app";

export const KIND_LABELS: Record<string, string> = {
  write: "文件写入确认",
  undo: "撤销改动确认",
  auto: "自主运行确认",
  escalate: "沙箱外越权执行确认",
  question: "需要人工回答",
  acp_permission: "ACP 权限确认",
};

export function useDecision(item: PendingDecisionItem, refresh?: () => void) {
  const removeDecision = useAppStore((s) => s.removeDecision);
  const pushToast = useAppStore((s) => s.pushToast);

  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [nowMs, setNowMs] = useState(() => Date.now());

  // State per question for `kind === "question"` (choice / text / form)
  const questions = item.questions ?? [];
  const [answers, setAnswers] = useState<QuestionAnswer[]>(() =>
    questions.map((q) => {
      if (q.type === "form" && q.fields) {
        const vals: Record<string, unknown> = {};
        for (const f of q.fields) {
          if (f.default !== undefined) vals[f.name] = f.default;
          else if (f.type === "select" && f.options?.length) vals[f.name] = f.options[0];
          else vals[f.name] = "";
        }
        return { choices: [], values: vals };
      }
      return { choices: [], text: "" };
    }),
  );

  useEffect(() => {
    if (!item.expires_at) return;
    const t = setInterval(() => setNowMs(Date.now()), 500);
    return () => clearInterval(t);
  }, [item.expires_at]);

  const remainingSecs = item.expires_at
    ? Math.max(0, Math.ceil((item.expires_at - nowMs) / 1000))
    : null;

  const submitAnswer = async (accepted: boolean, alsoCancel = false, remember = false) => {
    setSubmitting(true);
    setError(null);
    try {
      const normalizedAnswers =
        accepted && item.kind === "question" && questions.length > 0
          ? answers.map((a, idx) => {
              const q = questions[idx];
              if (q?.type === "form" && q.fields) {
                const rawVals = { ...(a.values ?? {}) };
                for (const f of q.fields) {
                  if (f.type === "number" && typeof rawVals[f.name] === "string") {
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

      const target = { session_id: item.session_id, decision_id: item.decision_id };
      let confirmed = false;
      try {
        const result = await rpc.call("decision/answer", {
          ...target, accepted, ...(remember && { remember }), answers: normalizedAnswers,
        });
        confirmed = result.resolved;
      } catch (err) {
        if (err instanceof RpcError && err.dataCode !== "already_resolved") throw err;
      }
      if (!confirmed) {
        // A missing request does not tell us which reply won. Never resend the operation.
        const record = await rpc.call("decision/get", target).catch(() => null);
        const resolution = record?.resolution;
        if (!resolution || typeof resolution !== "object" || !("accepted" in resolution)
          || typeof resolution.accepted !== "boolean") {
          setError("回复未确认，请连接原主机核对决定记录。");
          return;
        }
        pushToast("info", resolution.accepted ? "主机记录为已接受" : "主机记录为未接受");
      } else {
        pushToast("ok", accepted ? "已批准/提交" : "已拒绝");
        if (alsoCancel && item.turn_id) {
          await rpc.call("turn/cancel", { session_id: item.session_id, turn_id: item.turn_id })
            .catch(() => pushToast("warn", "已拒绝，原回合的取消结果未确认"));
        }
      }
      removeDecision(item.session_id, item.decision_id);
      refresh?.();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSubmitting(false);
    }
  };

  return { questions, answers, setAnswers, remainingSecs, submitting, submitAnswer, error };
}
