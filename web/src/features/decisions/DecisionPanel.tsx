import React, { useEffect, useState } from "react";
import { AlertTriangle, Check, Clock, ShieldAlert, X } from "lucide-react";
import { rpc, RpcError } from "../../rpc/client";
import type { QuestionAnswer } from "../../rpc/types.generated";
import { useAppStore, type PendingDecisionItem } from "../../stores/app";
import { DiffViewer } from "../../components/DiffViewer";

const KIND_LABELS: Record<string, string> = {
  write: "文件写入确认",
  undo: "撤销改动确认",
  auto: "自主运行确认",
  escalate: "沙箱外越权执行确认",
  question: "需要人工回答",
  acp_permission: "ACP 权限确认",
};

const DecisionCard: React.FC<{ item: PendingDecisionItem }> = ({ item }) => {
  const removeDecision = useAppStore((s) => s.removeDecision);
  const selectSession = useAppStore((s) => s.selectSession);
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

      await rpc.call("decision/answer", {
        session_id: item.session_id,
        decision_id: item.decision_id,
        accepted,
        ...(remember && { remember }),
        answers: normalizedAnswers,
      });
      removeDecision(item.decision_id);
      if (alsoCancel) {
        await rpc.call("turn/cancel", { session_id: item.session_id }).catch(() => {});
      }
      pushToast("ok", accepted ? "已批准/提交" : "已拒绝");
    } catch (err) {
      if (err instanceof RpcError && err.dataCode === "already_resolved") {
        removeDecision(item.decision_id);
        pushToast("info", "该决定已在其他终端处理");
      } else {
        setError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div
      className="rounded-md border p-3 text-xs"
      style={{
        borderColor: item.kind === "escalate" ? "var(--danger)" : "var(--warn)",
        background: "var(--bg-surface)",
      }}
    >
      <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-1.5 font-semibold">
          {item.kind === "escalate" ? (
            <ShieldAlert size={14} style={{ color: "var(--danger)" }} />
          ) : (
            <AlertTriangle size={14} style={{ color: "var(--warn)" }} />
          )}
          <span>{KIND_LABELS[item.kind] ?? `待决定 (${item.kind})`}</span>
        </div>
        <div className="flex items-center gap-2">
          {remainingSecs !== null && (
            <span
              className="tabular inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px]"
              style={{ background: "var(--warn-soft)", color: "var(--warn)" }}
            >
              <Clock size={11} />
              {remainingSecs}s ({item.on_timeout || "deny"})
            </span>
          )}
          <button
            type="button"
            onClick={() => selectSession(item.session_id)}
            className="mono rounded px-1.5 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
            style={{ color: "var(--accent)" }}
          >
            {item.session_id.slice(0, 8)}
          </button>
        </div>
      </div>

      {item.summary && (
        <p className="mb-2 whitespace-pre-wrap text-xs" style={{ color: "var(--text-primary)" }}>
          {item.summary}
        </p>
      )}

      {item.paths && item.paths.length > 0 && (
        <div className="mb-2 flex flex-wrap gap-1">
          {item.paths.map((p) => (
            <span
              key={p}
              className="mono max-w-full break-all rounded border px-1.5 py-0.5 text-[11px]"
              style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
            >
              {p}
            </span>
          ))}
        </div>
      )}

      {item.program && (
        <pre
          className="mono mb-2 max-h-48 overflow-auto rounded border p-2 text-[11px]"
          style={{ background: "var(--bg-code)", borderColor: "var(--border-subtle)" }}
        >
          {item.program}
        </pre>
      )}

      {item.diff && (
        <div className="mb-2.5">
          <DiffViewer diff={item.diff} maxHeight="240px" />
        </div>
      )}

      {/* Structured questions & forms */}
      {item.kind === "question" && questions.length > 0 && (
        <div className="mb-3 space-y-3">
          {questions.map((q, qIdx) => {
            const ans = answers[qIdx] ?? { choices: [], text: "", values: {} };
            return (
              <div
                key={qIdx}
                className="rounded border p-2.5"
                style={{ borderColor: "var(--border-subtle)", background: "var(--bg-canvas)" }}
              >
                {q.header && (
                  <div className="mb-0.5 font-semibold" style={{ color: "var(--accent)" }}>
                    {q.header}
                  </div>
                )}
                <div className="mb-2 font-medium">{q.question}</div>

                {q.type === "form" && q.fields ? (
                  <div className="space-y-2">
                    {q.fields.map((f) => {
                      const val = ans.values?.[f.name] ?? "";
                      return (
                        <div key={f.name}>
                          <label className="mb-1 block text-[11px]" style={{ color: "var(--text-secondary)" }}>
                            {f.label || f.name}
                            {f.required ? " *" : ""}
                          </label>
                          {f.type === "select" && f.options ? (
                            <select
                              value={String(val)}
                              onChange={(e) => {
                                const next = answers.slice();
                                next[qIdx] = {
                                  ...ans,
                                  values: { ...(ans.values ?? {}), [f.name]: e.target.value },
                                };
                                setAnswers(next);
                              }}
                              className="w-full rounded border px-2 py-1 text-xs"
                              style={{
                                background: "var(--bg-input)",
                                borderColor: "var(--border-default)",
                              }}
                            >
                              {f.options.map((opt) => (
                                <option key={opt} value={opt}>
                                  {opt}
                                </option>
                              ))}
                            </select>
                          ) : (
                            <input
                              type={f.type === "number" ? "number" : "text"}
                              value={String(val)}
                              placeholder={f.placeholder || ""}
                              onChange={(e) => {
                                const next = answers.slice();
                                next[qIdx] = {
                                  ...ans,
                                  values: { ...(ans.values ?? {}), [f.name]: e.target.value },
                                };
                                setAnswers(next);
                              }}
                              className="w-full rounded border px-2 py-1 text-xs"
                              style={{
                                background: "var(--bg-input)",
                                borderColor: "var(--border-default)",
                              }}
                            />
                          )}
                        </div>
                      );
                    })}
                  </div>
                ) : q.options && q.options.length > 0 ? (
                  <div className="space-y-1.5">
                    {q.options.map((opt) => {
                      const selected = (ans.choices ?? []).includes(opt.label);
                      return (
                        <label
                          key={opt.label}
                          className="flex cursor-pointer items-start gap-2 rounded border px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                          style={{
                            borderColor: selected ? "var(--accent)" : "var(--border-subtle)",
                            background: selected ? "var(--accent-soft)" : "transparent",
                          }}
                        >
                          <input
                            type={q.multi_select ? "checkbox" : "radio"}
                            name={`q-${item.decision_id}-${qIdx}`}
                            checked={selected}
                            onChange={() => {
                              const next = answers.slice();
                              const curChoices = ans.choices ?? [];
                              const updated = q.multi_select
                                ? selected
                                  ? curChoices.filter((c) => c !== opt.label)
                                  : [...curChoices, opt.label]
                                : [opt.label];
                              next[qIdx] = { ...ans, choices: updated };
                              setAnswers(next);
                            }}
                            className="mt-0.5"
                          />
                          <div>
                            <div className="font-medium">{opt.label}</div>
                            {opt.description && (
                              <div className="text-[11px]" style={{ color: "var(--text-secondary)" }}>
                                {opt.description}
                              </div>
                            )}
                          </div>
                        </label>
                      );
                    })}
                    <input
                      type="text"
                      value={ans.text ?? ""}
                      onChange={(e) => {
                        const next = answers.slice();
                        next[qIdx] = { ...ans, text: e.target.value };
                        setAnswers(next);
                      }}
                      placeholder="补充说明（可选）"
                      className="mt-1 w-full rounded border px-2 py-1 text-xs"
                      style={{
                        background: "var(--bg-input)",
                        borderColor: "var(--border-default)",
                      }}
                    />
                  </div>
                ) : (
                  <textarea
                    rows={2}
                    value={ans.text ?? ""}
                    onChange={(e) => {
                      const next = answers.slice();
                      next[qIdx] = { ...ans, text: e.target.value };
                      setAnswers(next);
                    }}
                    placeholder="输入你的回答..."
                    className="w-full rounded border px-2 py-1.5 text-xs"
                    style={{
                      background: "var(--bg-input)",
                      borderColor: "var(--border-default)",
                    }}
                  />
                )}
              </div>
            );
          })}
        </div>
      )}

      {error && (
        <div
          className="mb-2 rounded border px-2 py-1 text-xs"
          style={{
            borderColor: "var(--danger)",
            background: "var(--danger-soft)",
            color: "var(--danger)",
          }}
        >
          {error}
        </div>
      )}

      <div className="flex flex-wrap items-center gap-2">
        <button
          type="button"
          disabled={submitting}
          onClick={() => void submitAnswer(true)}
          className="inline-flex min-h-9 items-center gap-1 rounded-md px-3 py-1.5 text-xs font-medium disabled:opacity-50 sm:min-h-0"
          style={{ background: "var(--ok)", color: "var(--text-inverse)" }}
        >
          <Check size={13} />
          <span>{item.kind === "question" ? "提交回答" : item.kind === "escalate" ? "允许一次" : "批准"}</span>
        </button>
        {item.kind === "escalate" && (
          <button
            type="button"
            disabled={submitting}
            title="本会话中，同一解释器再次执行完全相同的命令时自动允许"
            onClick={() => void submitAnswer(true, false, true)}
            className="min-h-9 rounded-md border border-[var(--border-subtle)] px-3 text-xs font-medium hover:bg-[var(--ok-soft)] disabled:opacity-50 sm:min-h-7"
          >
            本会话记住
          </button>
        )}
        <button
          type="button"
          disabled={submitting}
          onClick={() => void submitAnswer(false, false)}
          className="inline-flex min-h-9 items-center gap-1 rounded-md border px-3 py-1.5 text-xs font-medium hover:bg-[var(--danger-soft)] disabled:opacity-50 sm:min-h-0"
          style={{ borderColor: "var(--danger)", color: "var(--danger)" }}
        >
          <X size={13} />
          <span>拒绝</span>
        </button>
        {(item.kind === "write" || item.kind === "escalate") && (
          <button
            type="button"
            disabled={submitting}
            onClick={() => void submitAnswer(false, true)}
            className="min-h-9 rounded-md border px-2.5 py-1.5 text-xs hover:bg-[var(--bg-hover)] disabled:opacity-50 sm:min-h-0"
            style={{ borderColor: "var(--border-default)", color: "var(--text-secondary)" }}
          >
            拒绝并取消回合
          </button>
        )}
      </div>
    </div>
  );
};

export const DecisionPanel: React.FC = () => {
  const decisions = useAppStore((s) => s.decisions);
  const list = Object.values(decisions).sort((a, b) => a.seq - b.seq);

  if (list.length === 0) {
    return (
      <div className="p-6 text-center text-xs" style={{ color: "var(--text-muted)" }}>
        当前没有待决定事项。
        <div className="mt-1">
          当模型请求写入、越权执行、提问或 ACP 权限确认时，会立刻同步到此处。
        </div>
      </div>
    );
  }

  return (
    <div className="space-y-3 p-3">
      {list.map((item) => (
        <DecisionCard key={item.decision_id} item={item} />
      ))}
    </div>
  );
};
