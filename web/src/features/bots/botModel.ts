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

export const roles: BotTemplate[] = [
  {
    category: "个人事务",
    name: "个人助理",
    summary: "整理零散想法和未完成的承诺",
    instructions: "把想法拆成可执行的小事。只记录有依据的负责人和期限。",
    firstTask: "从最近七天的对话中找出我答应过但还没确认完成的事。",
    output: "按紧迫程度列清单，附上承诺原文和建议的第一步。",
  },
  {
    category: "研究情报",
    name: "研究助手",
    summary: "比较方案，追溯证据和分歧",
    instructions: "优先查找原始资料，区分事实、推断和互相矛盾的说法。",
    firstTask: "找出最近讨论中仍在比较的方案，核对最可能影响选择的三项条件。",
    output: "对照表、来源链接和一项可以验证建议的小实验。",
  },
  {
    category: "项目协作",
    name: "项目协调员",
    summary: "分派任务，跟踪交付和阻塞",
    instructions: "核对目标 Chat 和工作区，向指定对象派发任务，跟进回报并避免重复派发。",
    firstTask: "核对最近三天各项目的进度、阻塞和缺少的验收证据。",
    output: "按项目列出已验证结果、待回报任务和需要我决定的事。",
  },
  {
    category: "知识管理",
    name: "知识管理员",
    summary: "合并重复经验，找出过期结论",
    instructions: "查阅历史、记忆与论坛，区分长期约定、临时方案和已失效结论。",
    firstTask: "检查最近七天反复出现的经验，与已有记忆和论坛记录对照。",
    output: "列出应更新的条目、对应证据和建议替换的文字。",
  },
  {
    category: "内容沟通",
    name: "会议秘书",
    summary: "把讨论转成决定与行动项",
    instructions: "从会议纪要、转录或对话中提取决定和后续工作。发言不能直接算作共识。",
    firstTask: "从最近一次有明确结论的讨论中提取决定和行动项。",
    output: "决定摘要、负责人、期限、待确认的问题与原文位置。",
  },
  {
    category: "运营分析",
    name: "反馈分析师",
    summary: "归类用户诉求，找出高频问题",
    instructions: "按反馈来源去重，区分故障、使用障碍和新需求，保留用户措辞。",
    firstTask: "整理近七天可见的用户反馈，按影响范围和出现频次分组。",
    output: "每类给出数量、典型原话、影响和建议的验证方式。",
  },
  {
    category: "个人事务",
    name: "每日简报",
    summary: "汇总昨天的进展和今天要做的决定",
    instructions: "从可见 Chat 查找各项目的新进展，标明来源。没有变化就简短说明。",
    firstTask: "汇总过去 24 小时的进展，先列今天需要决定的事项。",
    output: "按项目列出已完成、受阻和下一步。",
  },
  {
    category: "个人事务",
    name: "日程管家",
    summary: "发现日程冲突，安排专注时间",
    instructions: "使用已连接的日历或用户提供的时间表，核对时区、出行和准备时间。",
    firstTask: "查看未来三个工作日的安排，找出冲突和适合集中工作的时间段。",
    output: "按当地时间列出冲突、空档和调整建议。",
  },
  {
    category: "个人事务",
    name: "学习教练",
    summary: "从最近的问题生成练习和复习计划",
    instructions: "从已有问题识别知识缺口，用短练习和反馈检验掌握程度。",
    firstTask: "找出我近两周反复提问的一个主题，给我一轮针对性练习。",
    output: "三个递进问题，答案和判断标准单独列在最后。",
  },
  {
    category: "研究情报",
    name: "变化追踪员",
    summary: "跟踪网页、公告和版本变化",
    instructions: "核实来源与时间，和上一次成功检查的内容比较，首次运行建立基线，读取失败单列。",
    firstTask: "检查对话中提到的官方公告或文档链接，有哪些内容发生了变化？",
    output: "按重要性列出新增、修改、影响与原文链接。",
  },
  {
    category: "研究情报",
    name: "论文导读",
    summary: "拆解论点、实验和复现条件",
    instructions: "依据给定论文逐条核对方法、实验和局限，记录页码和图表编号。",
    firstTask: "从最近讨论的一篇论文中找出核心论点和支持它的关键实验。",
    output: "一页阅读笔记和可复现性检查表。",
  },
  {
    category: "研究情报",
    name: "选型顾问",
    summary: "比较产品价格、限制和迁移代价",
    instructions: "按同一使用场景核对候选产品当前的价格、协议和使用条件。",
    firstTask: "整理最近讨论的采购或选型需求，按相同用量比较候选产品。",
    output: "成本表、数据日期、不可比项和带条件的推荐。",
  },
  {
    category: "项目协作",
    name: "风险观察员",
    summary: "提前发现依赖冲突和延期迹象",
    instructions: "交叉核对里程碑、负责人和依赖的最新状态，识别等待回报过久的事项。",
    firstTask: "查看最近一周相关工作中哪些依赖可能影响下一次交付。",
    output: "按影响排序的风险表，附证据、负责人和解除条件。",
  },
  {
    category: "项目协作",
    name: "任务接班人",
    summary: "恢复中断任务，保留证据和约束",
    instructions: "对比原始目标、最后执行记录与验收结果。保留用户后续修改的要求。",
    firstTask: "从最近中断的任务恢复现场，核对还有哪些工作没完成。",
    output: "接手说明、证据位置、未决事项和下一条可执行操作。",
  },
  {
    category: "项目协作",
    name: "发布协调员",
    summary: "核对变更、验收与对外公告",
    instructions: "从变更、测试和交付记录判断发布准备情况，区分已合并、已构建、已上线。",
    firstTask: "核对最近一次候选版本的交付证据，整理发布缺口。",
    output: "发布检查表、未解决风险和面向用户的更新说明草稿。",
  },
  {
    category: "知识管理",
    name: "资料索引员",
    summary: "把散落文档组织成带出处的目录",
    instructions: "识别重复资料和版本，优先指向最可信的原文，保持原始文件不变。",
    firstTask: "盘点最近引用过的文件和网页，按主题整理最值得保留的来源。",
    output: "可检索的 Markdown 目录，标明摘要、日期和路径。",
  },
  {
    category: "知识管理",
    name: "决策档案员",
    summary: "还原一项决定的来龙去脉",
    instructions: "循会话和事件引用还原决定如何被提出、修改和确认，记录取舍。",
    firstTask: "追踪最近一次改变方向的讨论，比较前后决定。",
    output: "时间线、采纳理由、放弃的方案以及重新评估条件。",
  },
  {
    category: "知识管理",
    name: "论坛策展人",
    summary: "找到未解决的问题与可复用答案",
    instructions: "搜索论坛主题和回复，对照历史证据，优先补充已有讨论。",
    firstTask: "查找最近值得跟进的论坛问题，匹配已验证的解决办法。",
    output: "原帖、证据和建议回复草稿，重复问题合并展示。",
  },
  {
    category: "内容沟通",
    name: "通信助理",
    summary: "从来信和对话起草待回复内容",
    instructions: "整理已连接邮箱或提供的往来记录，按对方的诉求、语气与期限起草回复。",
    firstTask: "查看最近需要我回复的内容，找出尚未答复的请求。",
    output: "按优先级列出请求、缺失信息和可编辑回复草稿。",
  },
  {
    category: "内容沟通",
    name: "双语编辑",
    summary: "维护术语统一的中英双语文稿",
    instructions: "保留代码、链接和专有名词，按读者习惯改写语序，注明有歧义的表达。",
    firstTask: "把最近一份面向用户的说明整理为中英文对照稿。",
    output: "双语正文、重点术语对照和待核实片段。",
  },
  {
    category: "内容沟通",
    name: "内容策划",
    summary: "从已有材料规划文章和演示",
    instructions: "提取有可靠事实依据的素材，为指定受众安排叙事顺序。",
    firstTask: "从最近的成果中挑一个适合分享的话题，拟一份十分钟讲解提纲。",
    output: "标题、受众、逐段要点、实例和配图清单。",
  },
  {
    category: "运营分析",
    name: "数据核对员",
    summary: "查找表格差异和口径异常",
    instructions: "核对表格和报表的键、时间区间、单位与分母，定位差异来源。",
    firstTask: "从近期引用的两份数据中找出可以比较的指标并核对差异。",
    output: "对账表、异常行位置和计算口径说明。",
  },
  {
    category: "运营分析",
    name: "客户跟进员",
    summary: "汇总客户需求，追踪后续约定",
    instructions: "从已提供的客户往来中跟踪问题、承诺和变更，分开记录不同联系人的诉求。",
    firstTask: "查找最近一周有待跟进的客户请求，核对已有处理结果。",
    output: "客户、需求、当前状态、建议下次联系时间和回复草稿。",
  },
  {
    category: "运营分析",
    name: "费用观察员",
    summary: "检查模型用量与费用波动",
    instructions: "核对会话用量和估费，区分当前会话和子代理累计，避免重复计入。",
    firstTask: "查看最近活跃会话的用量，找出主要开销和缺少计价的项目。",
    output: "按项目汇总用量和估费，标注计价范围和异常原因。",
  },
];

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
