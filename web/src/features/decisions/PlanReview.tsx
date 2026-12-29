import type { QuestionAnswer } from "../../rpc/types.generated";
import type { PendingDecisionItem } from "../../stores/app";

export function PlanReview({ questions, answers, setAnswers }: {
  questions: NonNullable<PendingDecisionItem["questions"]>;
  answers: QuestionAnswer[];
  setAnswers: (answers: QuestionAnswer[]) => void;
}) {
  const [action, permission] = questions;
  const selected = (i: number) => questions[i].options?.find(o => o.label === answers[i]?.choices?.[0]);
  const execute = selected(0)?.executes_plan;
  const control = "w-full min-w-0 rounded border border-[var(--border-default)] bg-[var(--bg-input)] px-2 py-1.5 text-xs";
  return (
    <div className="mb-2 space-y-2">
      <div className="whitespace-pre-wrap leading-relaxed [overflow-wrap:anywhere]">{action.question}</div>
      <div className="grid gap-2 [grid-template-columns:repeat(auto-fit,minmax(min(100%,13rem),1fr))]">
        {(execute ? [action, permission] : [action]).map((q, i) => (
          <label key={q.id} className="min-w-0 space-y-1">
            <span className="block font-medium">{i === 0 ? "下一步" : q.header}</span>
            <select className={control} value={answers[i]?.choices?.[0] ?? ""}
              onChange={e => {
                const value = e.target.value;
                const next = answers.slice();
                next[i] = { ...next[i], choices: [value] };
                if (i === 0 && !q.options?.find(o => o.label === value)?.executes_plan) {
                  next[1] = { choices: [permission.options![0].label] };
                }
                setAnswers(next);
              }}>
              {i === 0 && <option value="" disabled>请选择处理方式</option>}
              {q.options?.map(o => <option key={o.label}>{o.label}</option>)}
            </select>
            <span className="block text-[11px] text-[var(--text-secondary)]">
              {selected(i)?.description}{i === 1 && " · 对本会话生效"}
            </span>
          </label>
        ))}
      </div>
      <textarea className={control} rows={2} aria-label="计划反馈" placeholder="补充要求或修改意见（可选）"
        value={answers[0]?.text ?? ""} onChange={e => setAnswers([{ ...answers[0], text: e.target.value }, answers[1]])} />
    </div>
  );
}
