import React, { useEffect, useMemo, useState } from "react";
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronUp,
  Clock,
  ExternalLink,
  ShieldAlert,
  X,
} from "lucide-react";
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

export interface InlineDecisionDockProps {
  sessionId: string;
  onRefreshSession: () => void;
}

const InlineDecisionItem: React.FC<{
  item: PendingDecisionItem;
  onRefreshSession: () => void;
}> = ({ item, onRefreshSession }) => {
  const removeDecision = useAppStore((s) => s.removeDecision);
  const inBot = useAppStore((s) => s.botRoute === item.session_id);
  const details = React.useRef<HTMLDialogElement>(null);
  const openRightTab = useAppStore((s) => s.openRightTab);
  const pushToast = useAppStore((s) => s.pushToast);

  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [showDiff, setShowDiff] = useState(false);
  const [nowMs, setNowMs] = useState(() => Date.now());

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
      onRefreshSession();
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

  const isEscalate = item.kind === "escalate";

  return (
    <div
      className="rounded-xl border px-3 py-2.5 text-xs"
      style={{
        borderColor: isEscalate ? "var(--danger)" : "var(--border-default)",
        background: "var(--bg-elevated)",
      }}
    >
      <div className="mb-1.5 flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-1.5 font-medium" style={{ color: "var(--text-primary)" }}>
          {isEscalate ? (
            <ShieldAlert size={13} style={{ color: "var(--danger)" }} />
          ) : (
            <AlertTriangle size={13} style={{ color: "var(--warn)" }} />
          )}
          <span>{KIND_LABELS[item.kind] ?? `待决定 (${item.kind})`}</span>
        </div>
        <div className="flex items-center gap-1.5">
          {remainingSecs !== null && (
            <span
              className="mono tabular inline-flex items-center gap-1 rounded-full px-1.5 py-0.5 text-[10px]"
              style={{ background: "var(--warn-soft)", color: "var(--warn)" }}
            >
              <Clock size={10} />
              {remainingSecs}s ({item.on_timeout || "deny"})
            </span>
          )}
          <button
            type="button"
            onClick={() => inBot ? details.current?.showModal() : openRightTab("decisions")}
            className="inline-flex items-center gap-0.5 rounded px-1.5 py-0.5 text-[10px] hover:bg-[var(--bg-hover)]"
            style={{ color: "var(--text-muted)" }}
            title={inBot ? "查看本次请求" : "在右侧审批中心展开查看"}
          >
            <ExternalLink size={10} />
            <span>详情</span>
          </button>
          {inBot && (
            <dialog ref={details} aria-label="Bot 请求详情"
              className="m-auto max-h-[88dvh] w-[min(36rem,94vw)] rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-4 text-sm text-[var(--text-primary)] shadow-xl backdrop:bg-black/40">
              <header className="mb-2 flex items-center justify-between">
                <h3>{KIND_LABELS[item.kind] ?? item.kind}</h3>
                <button type="button" aria-label="关闭" className="p-2" onClick={() => details.current?.close()}><X size={16} /></button>
              </header>
              <p className="mb-3 break-all text-xs text-[var(--text-muted)]">{item.session_id} · #{item.seq}</p>
              <div className="space-y-3 text-xs leading-5 [overflow-wrap:anywhere]">
                {item.workspace && <p>{item.workspace}</p>}
                <p className="whitespace-pre-wrap">{item.summary}</p>
                {item.paths?.map((path) => <code className="block" key={path}>{path}</code>)}
                {item.program && <pre className="whitespace-pre-wrap">{item.program}</pre>}
                {item.diff && <DiffViewer diff={item.diff} maxHeight="50dvh" />}
                {questions.map((q, i) => <p key={i}>{q.question}</p>)}
                <p className="text-[var(--text-muted)]">关闭详情后，在原卡片中回答或审批。</p>
              </div>
            </dialog>
          )}
        </div>
      </div>

      {item.summary && (
        <p className="mb-2 whitespace-pre-wrap leading-relaxed" style={{ color: "var(--text-primary)" }}>
          {item.summary}
        </p>
      )}

      {item.paths && item.paths.length > 0 && (
        <div className="mb-2 flex flex-wrap gap-1">
          {item.paths.map((p) => (
            <span
              key={p}
              className="mono max-w-full break-all rounded border px-1.5 py-0.5 text-[11px]"
              style={{
                borderColor: "var(--border-subtle)",
                background: "var(--bg-surface)",
                color: "var(--text-secondary)",
              }}
            >
              {p}
            </span>
          ))}
        </div>
      )}

      {item.program && (
        <pre
          className="mono mb-2 max-h-32 overflow-auto rounded-lg border p-2 text-[11px]"
          style={{
            background: "var(--bg-code)",
            borderColor: "var(--border-subtle)",
            color: "var(--text-primary)",
          }}
        >
          {item.program}
        </pre>
      )}

      {item.diff && (
        <div className="mb-2">
          <button
            type="button"
            onClick={() => setShowDiff((v) => !v)}
            className="mb-1 inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
            style={{ color: "var(--accent)" }}
          >
            {showDiff ? <ChevronUp size={12} /> : <ChevronDown size={12} />}
            <span>{showDiff ? "收起改动预览" : "查看改动 Diff"}</span>
          </button>
          {showDiff && <DiffViewer diff={item.diff} maxHeight="180px" />}
        </div>
      )}

      {item.kind === "question" && questions.length > 0 && (
        <div className="mb-2.5 space-y-2">
          {questions.map((q, qIdx) => {
            const ans = answers[qIdx] ?? { choices: [], text: "", values: {} };
            return (
              <div
                key={q.id ?? qIdx}
                className="rounded-lg border p-2"
                style={{
                  borderColor: "var(--border-subtle)",
                  background: "var(--bg-surface)",
                }}
              >
                {q.header && (
                  <div className="mb-0.5 text-[11px] font-semibold" style={{ color: "var(--accent)" }}>
                    {q.header}
                  </div>
                )}
                <div className="mb-1.5 font-medium" style={{ color: "var(--text-primary)" }}>
                  {q.question}
                </div>

                {q.type === "form" && q.fields ? (
                  <div className="space-y-1.5">
                    {q.fields.map((f) => {
                      const val = ans.values?.[f.name] ?? "";
                      return (
                        <div key={f.name}>
                          <label
                            className="mb-0.5 block text-[11px]"
                            style={{ color: "var(--text-secondary)" }}
                          >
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
                  <div className="space-y-1">
                    {q.options.map((opt) => {
                      const selected = (ans.choices ?? []).includes(opt.label);
                      return (
                        <label
                          key={opt.label}
                          className="flex cursor-pointer items-start gap-2 rounded-md border px-2 py-1 hover:bg-[var(--bg-hover)]"
                          style={{
                            borderColor: selected ? "var(--accent)" : "var(--border-subtle)",
                            background: selected ? "var(--accent-soft)" : "transparent",
                          }}
                        >
                          <input
                            type={q.multi_select ? "checkbox" : "radio"}
                            name={`inline-q-${item.decision_id}-${qIdx}`}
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
                          <div className="min-w-0">
                            <div className="font-medium">{opt.label}</div>
                            {opt.description && (
                              <div className="text-[11px]" style={{ color: "var(--text-muted)" }}>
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
      )}

      {error && (
        <div
          className="mb-2 rounded border px-2 py-1 text-[11px]"
          style={{
            borderColor: "var(--danger)",
            background: "var(--danger-soft)",
            color: "var(--danger)",
          }}
        >
          {error}
        </div>
      )}

      <div
        className="sticky bottom-0 -mx-3 -mb-2.5 mt-2 flex flex-wrap items-center gap-1.5 rounded-b-xl border-t px-3 py-2"
        style={{ background: "var(--bg-elevated)", borderColor: "var(--border-subtle)" }}
      >
        <button
          type="button"
          disabled={submitting}
          onClick={() => void submitAnswer(true)}
          className="inline-flex min-h-9 items-center gap-1 rounded-md px-3 text-xs font-medium disabled:opacity-45 sm:h-7 sm:min-h-0 sm:px-2.5"
          style={{ background: "var(--ok)", color: "var(--text-inverse)" }}
        >
          <Check size={12} />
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
          className="inline-flex min-h-9 items-center gap-1 rounded-md border px-3 text-xs font-medium hover:bg-[var(--danger-soft)] disabled:opacity-45 sm:h-7 sm:min-h-0 sm:px-2.5"
          style={{ borderColor: "var(--danger)", color: "var(--danger)" }}
        >
          <X size={12} />
          <span>拒绝</span>
        </button>
        {(item.kind === "write" || item.kind === "escalate") && (
          <button
            type="button"
            disabled={submitting}
            onClick={() => void submitAnswer(false, true)}
            className="inline-flex min-h-9 items-center rounded-md border px-2.5 text-xs hover:bg-[var(--bg-hover)] disabled:opacity-45 sm:h-7 sm:min-h-0 sm:px-2"
            style={{ borderColor: "var(--border-default)", color: "var(--text-secondary)" }}
          >
            拒绝并取消回合
          </button>
        )}
      </div>
    </div>
  );
};

export const InlineDecisionDock: React.FC<InlineDecisionDockProps> = ({
  sessionId,
  onRefreshSession,
}) => {
  const decisions = useAppStore((s) => s.decisions);
  const [expandedAll, setExpandedAll] = useState(false);

  const items = useMemo(
    () =>
      Object.values(decisions)
        .filter((d) => d.session_id === sessionId)
        .sort((a, b) => a.seq - b.seq),
    [decisions, sessionId],
  );

  if (items.length === 0) return null;

  const hasEscalate = items.some((d) => d.kind === "escalate");
  const visibleItems = expandedAll ? items : items.slice(0, 1);

  return (
    <div
      className="praxis-animate-in mb-2 rounded-2xl border p-2.5"
      style={{
        borderColor: hasEscalate ? "var(--danger)" : "var(--warn)",
        background: "var(--bg-surface)",
        boxShadow: "var(--shadow-composer)",
      }}
    >
      <div className="mb-2 flex items-center justify-between gap-2 px-0.5">
        <div className="flex items-center gap-2 text-xs font-medium">
          <span
            className="inline-block h-2 w-2 shrink-0 animate-pulse rounded-full"
            style={{ background: hasEscalate ? "var(--danger)" : "var(--warn)" }}
          />
          <span style={{ color: "var(--text-primary)" }}>
            需要你的确认
          </span>
          <span
            className="mono tabular rounded-full px-1.5 py-0.5 text-[10px] font-semibold"
            style={{
              background: hasEscalate ? "var(--danger-soft)" : "var(--warn-soft)",
              color: hasEscalate ? "var(--danger)" : "var(--warn)",
            }}
          >
            {items.length}
          </span>
        </div>

        {items.length > 1 && (
          <button
            type="button"
            onClick={() => setExpandedAll((v) => !v)}
            className="inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
            style={{ color: "var(--text-secondary)" }}
          >
            {expandedAll ? (
              <>
                <ChevronUp size={12} />
                <span>收起至首项</span>
              </>
            ) : (
              <>
                <ChevronDown size={12} />
                <span>展开全部 ({items.length})</span>
              </>
            )}
          </button>
        )}
      </div>

      <div className="max-h-[40dvh] space-y-2 overflow-y-auto overscroll-contain">
        {visibleItems.map((item) => (
          <InlineDecisionItem
            key={item.decision_id}
            item={item}
            onRefreshSession={onRefreshSession}
          />
        ))}
      </div>
    </div>
  );
};
