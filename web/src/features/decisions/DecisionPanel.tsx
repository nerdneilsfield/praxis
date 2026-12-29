import { PlanReview } from "./PlanReview";
import React from "react";
import { AlertTriangle, Check, Clock, ShieldAlert, X } from "lucide-react";
import { KIND_LABELS, useDecision } from "./useDecision";
import { useStore } from "zustand";
import { showConnectedSession, useConnections, type Connection } from "../../rpc/connection";
import { cancelOriginal, retryReply, checkReply, dismissReply } from "../../rpc/replies";
import { decisionKey, type PendingDecisionItem } from "../../stores/app";
import { DiffViewer } from "../../components/DiffViewer";

type DecisionNavigation = { onNavigate?: () => void };

const DecisionCard: React.FC<DecisionNavigation & { conn: Connection; item: PendingDecisionItem }> = ({ conn, item, onNavigate }) => {
  const formId = React.useId();
  const { questions, isPlan, answers, setAnswers, countdown, submitting, submitAnswer, error } =
    useDecision(conn, item);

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
          <span>{isPlan ? "计划审批" : KIND_LABELS[item.kind] ?? `待决定 (${item.kind})`}</span>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {countdown && (
            <span
              className="tabular inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px]"
              style={{ background: "var(--warn-soft)", color: "var(--warn)" }}
            >
              <Clock size={11} />
              {countdown}
            </span>
          )}
          <button
            type="button"
            disabled={conn.client.getState() !== "connected"}
            onClick={() => {
              if (showConnectedSession(conn, item.session_id)) onNavigate?.();
            }}
            title={`打开会话 ${item.session_id}`}
            className="mono rounded px-1.5 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
            style={{ color: "var(--accent)" }}
          >
            打开会话 · {item.session_id.slice(0, 8)}
          </button>
        </div>
      </div>

      {!isPlan && item.summary && (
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
      {isPlan ? (
        <PlanReview questions={questions} answers={answers} setAnswers={setAnswers} />
      ) : item.kind === "question" && questions.length > 0 && (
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
                            name={`${formId}-${qIdx}`}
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
          disabled={submitting || (isPlan && !answers[0]?.choices?.length)}
          onClick={() => void submitAnswer(true)}
          className="inline-flex min-h-9 items-center gap-1 rounded-md px-3 py-1.5 text-xs font-medium disabled:opacity-50 sm:min-h-0"
          style={{ background: "var(--ok)", color: "var(--text-inverse)" }}
        >
          <Check size={13} />
          <span>{isPlan ? answers[0]?.choices?.[0] ?? "提交选择" : item.kind === "question" ? "提交回答" : item.kind === "escalate" ? "允许一次" : "批准"}</span>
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
        {item.turn_id && (item.kind === "write" || item.kind === "escalate") && (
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

function HostDecisions({ conn, primary, onNavigate }: DecisionNavigation & { conn: Connection; primary: boolean }) {
  const decisions = useStore(conn.store, s => s.decisions);
  const replies = useStore(conn.replies, s => s);
  const online = conn.canReply();
  const list = Object.values(decisions).sort((a, b) => a.seq - b.seq);
  return <section hidden={!primary} className="space-y-2 p-3 text-xs">
    <h3 className="break-all font-semibold"><bdi>{conn.label}</bdi> · {conn.key.slice(0,8)} · {online ? `${list.length} 项待办` : "离线，等待重连"}</h3>
    {Object.entries(replies).map(([key, reply]) => <div key={key} role="status" className="flex flex-wrap items-center gap-2 rounded bg-[var(--bg-surface)] p-2">
      <code title={reply.session_id}>{reply.session_id.slice(0,8)} / {reply.decision_id.slice(0,8)}</code>
      <span>{reply.message}</span>
      {(reply.state === "unknown" || reply.state === "retry" || reply.state === "editing") && <button disabled={!online} className="text-[var(--accent)] disabled:opacity-50" onClick={() => void checkReply(conn, reply)}>核对原结果</button>}
      {reply.state === "retry" && decisions[key] && <button disabled={!online} className="text-[var(--accent)] disabled:opacity-50" onClick={() => retryReply(conn, key)}>解锁手动重试</button>}
      {reply.state === "cancel" && <button disabled={!online} className="text-[var(--accent)] disabled:opacity-50" onClick={() => void cancelOriginal(conn, key)}>取消原回合</button>}
      {(reply.state === "confirmed" || reply.state === "error") && <button className="ml-auto" onClick={() => dismissReply(conn,key)}>收起</button>}
    </div>)}
    <div hidden={!primary} className="space-y-2">
      {list.map(item => <DecisionCard key={decisionKey(item.session_id, item.decision_id)} conn={conn} item={item} onNavigate={onNavigate} />)}
    </div>
  </section>;
}

export function DecisionPanel({ onNavigate }: DecisionNavigation) {
  const connections = useConnections();
  return <div className="decision-panel divide-y divide-[var(--border-subtle)]">
    {connections.map(conn => {
      const primary = !conn.instanceKey || (connections.find(c => c.instanceKey === conn.instanceKey && c.canReply())
        ?? connections.find(c => c.instanceKey === conn.instanceKey)) === conn;
      return <HostDecisions key={conn.key} conn={conn} primary={primary} onNavigate={onNavigate} />;
    })}
  </div>;
}
