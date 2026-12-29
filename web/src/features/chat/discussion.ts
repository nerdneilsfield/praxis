import type { KeyValueStorage } from "../../stores/app";
import type { RewriteContext } from "../../rpc/types.generated";
import { newClientMsgId } from "../../rpc/client";

export const modelKey = "praxis-prompt-enhancer-model";
export const contextKey = "praxis-prompt-enhancer-context";
export const contextOptions = {
  workspace: "当前会话 + 只读工作区",
  session: "仅当前会话",
  draft: "仅本话题",
} satisfies Record<RewriteContext, string>;
export function readScope(storage: KeyValueStorage): RewriteContext {
  const value = storage.getItem(contextKey);
  return value === "draft" || value === "session" ? value : "workspace";
}

export type DiscussionMode = "btw" | "grill" | "optimize";
export interface Choice {
  question: string;
  recommendation: string;
  reason: string;
  alternatives: string[];
}
export interface BtwTurn {
  question: string;
  answer: string;
  grill?: boolean;
  sources?: string[];
  choices?: Choice[];
  summary?: string;
}
export interface Topic {
  id: string;
  name: string;
  mode: DiscussionMode;
  turns: BtwTurn[];
  draft: string;
  decisions: string;
  source?: string;
  result?: string;
  resultSources?: string[];
  lastSource?: string;
  lastTurnCount?: number;
  lastDraft?: string;
  lastDecisions?: string;
  resultModel?: string;
  suffix?: string;
}
export interface BtwState {
  open: boolean;
  current: string;
  topics: Topic[];
  streamingAnswer: string;
  error: string | null;
  requestId: string | null;
}
export const emptyBtw: BtwState = {
  open: false,
  current: "",
  topics: [],
  streamingAnswer: "",
  error: null,
  requestId: null,
};
export function newTopic(): Topic {
  return { id: newClientMsgId(), name: "", mode: "btw", turns: [], draft: "", decisions: "" };
}
export function topicOf(btw?: BtwState) {
  return btw?.topics.find((t) => t.id === btw.current);
}
export function restoreDiscussion(storage: KeyValueStorage, sessionId: string): BtwState {
  const raw = storage.getItem(`praxis-discussion:${sessionId}`);
  if (raw) {
    try {
      const { current, topics } = JSON.parse(raw);
      if (Array.isArray(topics) && topics.some((t) => t.id === current)) {
        for (const topic of topics as Topic[]) {
          const pending = topic.turns.at(-1);
          if (pending && !pending.answer) {
            topic.draft = [pending.question, topic.draft].filter(Boolean).join("\n");
            topic.turns.pop();
          }
        }
        return { ...emptyBtw, current, topics };
      }
    } catch {
      /* A damaged entry must not prevent opening another discussion. */
    }
  }
  const topic = newTopic();
  return { ...emptyBtw, current: topic.id, topics: [topic] };
}
export function historyOf(topic: Topic) {
  return topic.turns.filter((t) => t.answer).map(({ question, answer }) => ({ question, answer }));
}
export const grillInstructions = `你在与用户讨论一个还没定型的需求。先查可以从本会话或项目核对的事实，不让用户替你查代码。每轮只问 1 到 3 个答案会改变方案的问题。有依赖关系就只问前一个。给每个问题一个建议、理由和至少一个有实质差异的备选。用户已经决定或拒绝的事不要反复问。注意用户提出的反例、约束与中途纠正。用户可以跳过问题或要求结束，此时给出共识，标明未决项。信息足够时不再提问。不要执行任务。用用户的语言，仅返回 JSON 对象。summary 必须是短字符串，alternatives 为字符串数组。格式为 {"summary":"已核实的事实、用户决定、待定假设，区分来源，简短表达","questions":[{"question":"问题","recommendation":"推荐方案","reason":"推荐理由及取舍","alternatives":["备选方案"]}]}。没有待讨论的问题时 questions 用空数组。`;
export const btwInstructions = `直接回答用户最新的旁路问题。只讨论，不执行主任务。利用话题记录和经用户确认的决定，不把助手建议当作用户要求。需要时核对可读取的材料，区分事实、推测和无法确定的部分。`;
export const discussionRules = `输入包含原始请求、旁路问答和用户决定。pendingAnswer 是用户追问或尚未发出的补充，需连同用户最后编辑的原文一起考虑。根据原始意图与用户最新明确确认的内容生成可独立执行的提示词。区分已核实事实、明确拒绝和未决事项。不要把助手推荐、备选项、推测和跳过的问题写成硬要求。保留用户的授权边界与原有变量。只输出提示词。`;
export const followups = [
  ["发现盲点", "我没想到的哪个问题会改变方案？先查证能查到的事实。"],
  ["挑战假设", "尝试推翻当前方案，指出最小反例和成立条件。"],
  ["比较方案", "让备选方案用同一个真实用例走一遍，比较可观察的差别。"],
  ["检查遗漏", "即使计划中的检查全绿，用户的目标仍可能怎样失败？"],
  ["核对上下文", "核对当前结论和已有材料，找出缺失或矛盾的证据。"],
  ["简化方案", "不改变核心行为，哪一步可以删掉？给出简化前后的对照。"],
  ["设计验收", "怎么从接收端验证真正的结果？补一个不应触发的正常对照。"],
  ["整理共识", "停止追问，分开整理已核实的事实、已确定与已拒绝的决定、尚未确认的假设。"],
];

// Recommendations remain suggestions until the user explicitly accepts one.
export function parseInterview(text: string): Pick<BtwTurn, "answer" | "choices" | "summary"> {
  let data;
  try {
    data = JSON.parse(text.trim().replace(/^```(?:json)?\s*|\s*```$/gi, ""));
  } catch {
    return { answer: text };
  }
  if (!Array.isArray(data?.questions)) return { answer: text };
  const summary =
    typeof data.summary === "string"
      ? data.summary
      : Object.entries(data.summary ?? {})
          .filter(([, value]) => typeof value === "string")
          .map(([key, value]) => key + "：" + value)
          .join("\n\n");
  const choices: Choice[] = data.questions
    .slice(0, 3)
    .filter(
      (q: Choice) =>
        q &&
        [q.question, q.recommendation, q.reason].every((t) => typeof t === "string" && t.trim()) &&
        Array.isArray(q.alternatives) &&
        q.alternatives.every((t) => typeof t === "string"),
    );
  if (!choices.length && (!summary.trim() || data.questions.length)) return { answer: text };
  const answer = [
    summary,
    ...choices.map(
      (q) =>
        `${q.question}\n建议：${q.recommendation}\n理由：${q.reason}\n备选：${q.alternatives.join(" / ")}`,
    ),
  ].join("\n\n");
  return { answer, choices, summary };
}
export function discussionInput(topic: Topic, request: string) {
  const history = historyOf(topic);
  const pendingAnswer = topic.mode === "optimize" && topic.draft !== request ? topic.draft.trim() : "";
  if (
    !history.length &&
    !topic.decisions.trim() &&
    !pendingAnswer &&
    (!topic.source || topic.source === request)
  )
    return request;
  return JSON.stringify({
    original: topic.source || history[0]?.question,
    history,
    decisions: topic.decisions,
    pendingAnswer: pendingAnswer || undefined,
    request,
  });
}
