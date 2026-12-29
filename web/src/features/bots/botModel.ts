import templates from "./templates.json";
import type { SessionSummary } from "../../rpc/types.generated";

export const cadenceLabels = {
  draft: "存为草稿",
  now: "立即执行",
  daily: "每天",
  weekdays: "工作日",
  weekly: "每周",
  every: "固定间隔",
  at: "指定时间",
};
export type Cadence = keyof typeof cadenceLabels;
export type TaskSetup = {
  firstTask: string;
  cadence: Cadence;
  time: string;
  weekday: number;
  interval: string;
  date: string;
  sources: string[];
  output: string;
};
export const defaultSetup: TaskSetup = {
  firstTask: "",
  cadence: "draft",
  time: "09:00",
  weekday: 1,
  interval: "2h",
  date: "",
  sources: [],
  output: "",
};
export type BotTemplate = {
  name: string;
  instructions: string;
  category: string;
  summary: string;
  firstTask: string;
  output: string;
  setup?: TaskSetup;
};

export const roles: BotTemplate[] = templates;

export function nextLocalHour(now = new Date()) {
  const next = new Date(now);
  next.setHours(next.getHours() + 1, 0, 0, 0);
  return new Date(next.getTime() - next.getTimezoneOffset() * 60000).toISOString().slice(0, 16);
}

export function scheduleSpec(task: TaskSetup) {
  switch (task.cadence) {
    case "draft":
    case "now":
      return null;
    case "every":
      if (!task.interval.trim()) throw new Error("请输入执行间隔，例如 30m");
      return { kind: "every" as const, spec: task.interval.trim() };
    case "at": {
      const time = new Date(task.date);
      if (!(time.getTime() > Date.now())) throw new Error("请选择将来的本地时间");
      return { kind: "at" as const, spec: time.toISOString() };
    }
    default: {
      if (!/^([01]\d|2[0-3]):[0-5]\d$/.test(task.time)) throw new Error("请选择有效的主机时间");
      const [hour, minute] = task.time.split(":").map(Number);
      const days =
        task.cadence === "daily" ? "*" : task.cadence === "weekdays" ? "1-5" : String(task.weekday);
      return { kind: "cron" as const, spec: `${minute} ${hour} * * ${days}` };
    }
  }
}

export function taskPrompt(task: TaskSetup) {
  return [
    task.firstTask.trim(),
    task.output.trim() && `交付要求\n${task.output.trim()}`,
    task.sources.length
      ? `查阅对话时只使用这些会话 ID，引用对应的事件序号。\n${JSON.stringify(task.sources)}`
      : "",
  ]
    .filter(Boolean)
    .join("\n\n");
}

export function botHref(sessionId: string, sidebar = false) {
  return `#/bots/${encodeURIComponent(sessionId)}${sidebar ? "?sidebar" : ""}`;
}

export function leaveSidebarBot() {
  if (window.location.hash.startsWith("#/bots/") && window.location.hash.endsWith("?sidebar")) {
    window.location.hash = "";
  }
}

export function botName(bot: SessionSummary) {
  return bot.name || bot.title || "未命名 Bot";
}

export function botScope(bot: SessionSummary) {
  return bot.bot_scope === "workspace" ? bot.workspace : "global";
}

export function scopeLabel(scope: string) {
  if (!scope) return "全部 Bot";
  if (scope === "global") return "全局";
  return scope.split(/[\\/]/).filter(Boolean).at(-1) ?? scope;
}

export function activeBots(bots: SessionSummary[], pins: string[], scope: string) {
  return bots
    .filter((bot) => !bot.archived_at && (!scope || botScope(bot) === scope))
    .sort(
      (a, b) =>
        Number(pins.includes(b.session_id)) - Number(pins.includes(a.session_id)) ||
        (b.last_activity_at ?? -1) - (a.last_activity_at ?? -1) ||
        a.session_id.localeCompare(b.session_id),
    );
}

export function status(s: SessionSummary) {
  if (s.archived_at) return "已归档";
  if (s.waiting) return "等你确认";
  if (s.state === "running") return "运行中";
  if (s.blocked) return "受阻";
  if (s.limited) return "已达上限";
  if (s.failed) return "失败";
  if (s.interrupted_seq) return "已中断";
  if (s.pending) return "排队中";
  return "空闲";
}

export function needsAttention(s: SessionSummary) {
  return (
    s.waiting ||
    s.unread_count > 0 ||
    (s.state !== "running" && Boolean(s.failed || s.interrupted_seq || s.blocked || s.limited))
  );
}

export function targetsFor(
  bot: Pick<SessionSummary, "session_id" | "bot_scope" | "workspace">,
  chats: SessionSummary[],
) {
  return chats.filter(
    (s) =>
      !s.archived_at &&
      !s.parent &&
      s.bot_instructions == null &&
      s.session_id !== bot.session_id &&
      (bot.bot_scope === "global" || s.workspace === bot.workspace),
  );
}

export function taskDraft(targets: SessionSummary[], delegate: boolean, task: string) {
  const ids = targets.map((s) => ({ session_id: s.session_id, workspace: s.workspace }));
  return [
    `目标 Chat（仅限以下 ID 和目录）\n${JSON.stringify(ids, null, 2)}`,
    "先核对目标。跳过已归档或不匹配的会话，报告原因。",
    delegate
      ? "请向每个目标派发下列任务并跟进回报。区分已投递与已验证完成。"
      : "只查阅目标会话，不派活、不写文件。按 Chat 汇总并标明来源。",
    task.trim(),
  ].join("\n");
}
