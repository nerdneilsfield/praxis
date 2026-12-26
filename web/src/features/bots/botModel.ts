import type { SessionSummary } from "../../rpc/types.generated";

export const roles = [
  {
    name: "每日简报",
    summary: "汇总昨天的进展和今天要做的决定",
    instructions:
      "查阅可见的 Chat，按项目整理过去 24 小时的新进展。先列需要我决定的事项，再列已完成和受阻的任务，附来源和下一步。没有变化就简短说明。只读，不发送消息或修改文件。",
  },
  {
    name: "研究助手",
    summary: "比较方案，追溯证据和分歧",
    instructions:
      "围绕我的问题比较候选方案，优先查找一手资料。标明出处、日期、适用条件和相反证据，分开陈述事实和推断，最后给出可验证的建议。",
  },
  {
    name: "项目协调员",
    summary: "分派任务，跟进结果与阻塞",
    instructions:
      "只向我指定的 Chat 派活。先核对工作区和会话 ID，任务里写清交付物与验收条件。跟踪回报，区分排队、执行中、失败和已验证完成。不要重复派活。",
  },
  {
    name: "个人助理",
    summary: "把零散想法整理成清单和草稿",
    instructions:
      "从我提供的材料整理待办、日期和依赖，标出尚未确认的内容。需要联系他人时先起草文字，等我明确确认后再发送。",
  },
];

export function botName(bot: SessionSummary) {
  return bot.name || bot.title || "未命名 Bot";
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

export function targetsFor(bot: SessionSummary, chats: SessionSummary[]) {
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
