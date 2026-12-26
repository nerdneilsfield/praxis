import { useState } from "react";
import type { PendingDecisionItem } from "../stores/app";
import type { RelayRpc } from "./rpc";

export function Decision({
  item,
  rpc,
  enabled,
}: {
  item: PendingDecisionItem;
  rpc: RelayRpc;
  enabled: boolean;
}) {
  const [sending, setSending] = useState(false);
  const [error, setError] = useState("");
  const questions = item.questions ?? [];
  const supported =
    item.kind !== "question" || (questions.length > 0 && questions.every((q) => q.type !== "form"));
  const canAnswer = rpc.permissions.includes("decide") && supported;

  async function answer(form: HTMLFormElement, accepted: boolean) {
    if (!enabled || !canAnswer || sending) return;
    setSending(true);
    setError("");
    const data = new FormData(form);
    const answers = questions.map((_, i) => ({
      choices: data.getAll(`q${i}`).map(String),
      text: String(data.get(`t${i}`) ?? "").trim() || null,
    }));
    try {
      await rpc.call("decision/answer", {
        session_id: item.session_id,
        decision_id: item.decision_id,
        accepted,
        answers: accepted && questions.length ? answers : undefined,
      });
    } catch (err) {
      setError(rpc.signal.aborted ? "审批结果未确认，请等待会话同步。" : (err as Error).message);
      setSending(false);
    }
  }

  return (
    <form className="relay-decision" onSubmit={(e) => e.preventDefault()}>
      <strong>
        {item.kind === "escalate" ? "请求在沙箱外执行" : item.kind === "question" ? "等待回答" : "等待确认"}
      </strong>
      <p>{item.summary}</p>
      {item.program && <pre>{item.program}</pre>}
      {item.paths?.map((path) => (
        <p key={path}>{path}</p>
      ))}
      {item.diff && (
        <details>
          <summary>查看改动</summary>
          <pre>{item.diff}</pre>
        </details>
      )}
      {canAnswer ? (
        <>
          {questions.map((q, i) => (
            <fieldset key={i}>
              <legend>{q.question}</legend>
              {q.options?.map((o) => (
                <label key={o.label}>
                  <input type={q.multi_select ? "checkbox" : "radio"} name={`q${i}`} value={o.label} />{" "}
                  {o.label} {o.description}
                </label>
              ))}
              <textarea aria-label={`回答第 ${i + 1} 题`} name={`t${i}`} rows={1} placeholder="输入回答" />
            </fieldset>
          ))}
          <button
            type="button"
            disabled={!enabled || sending}
            onClick={(e) => void answer(e.currentTarget.form!, false)}
          >
            拒绝
          </button>
          <button
            type="button"
            disabled={!enabled || sending}
            onClick={(e) => void answer(e.currentTarget.form!, true)}
          >
            {questions.length ? "提交回答" : "允许一次"}
          </button>
          {error && <p role="alert">{error}</p>}
        </>
      ) : (
        <small>请在主机上处理此请求。</small>
      )}
    </form>
  );
}
