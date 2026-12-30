import asking from "./asking.json";
import practitioners from "./practitioners.json";
import { decisionRule, enhancerTemplate } from "./enhancer";
import type { PromptAppRecipe } from "./PromptAppsModal";

const BUILTIN_RECIPES: PromptAppRecipe[] = [
  {
    id: "builtin-code-audit",
    name: "深度代码审计",
    category: "代码审查",
    description: "按指定维度审查模块或文件，定位真实缺陷与边界问题。",
    builtin: true,
    mode: "plan",
    fields: [
      {
        key: "target",
        label: "目标模块 / 文件",
        type: "text",
        placeholder: "例如：src/rpc/handlers.rs 或 web/src/features/chat/",
        required: true,
      },
      {
        key: "dimensions",
        label: "关注维度（可多选）",
        type: "multiselect",
        options: [
          "正确性与边界条件",
          "并发与状态同步",
          "安全与权限边界",
          "性能与内存分配",
          "可维护性与重复逻辑",
        ],
        defaultValue: "正确性与边界条件, 并发与状态同步",
      },
      {
        key: "output",
        label: "输出要求",
        type: "select",
        options: [
          "按严重程度列出问题（含文件行号、触发路径、最小修复建议）",
          "仅列出阻塞发布的高危 Bug 与修复补丁",
          "输出结构化审阅报告并给出可验证测试用例",
        ],
        defaultValue: "按严重程度列出问题（含文件行号、触发路径、最小修复建议）",
      },
    ],
    template:
      "请对以下目标执行深度代码审计：\n- 目标范围：{{target}}\n- 审查维度：{{dimensions}}\n- 输出要求：{{output}}\n\n要求：先追踪实际调用路径并读取源码再下结论，只报告可给出具体失败场景的问题。",
  },
  {
    id: "builtin-root-cause-fix",
    name: "根因排查与修复",
    category: "排错与复盘",
    description: "先复现和定位根因，再按约束实施最小修复。",
    builtin: true,
    mode: "build",
    fields: [
      {
        key: "symptom",
        label: "现象 / 报错日志",
        type: "textarea",
        placeholder: "粘贴完整报错堆栈、异常现象或错误表现…",
        required: true,
      },
      {
        key: "repro",
        label: "复现命令 / 触发步骤",
        type: "text",
        placeholder: "例如：cd web && bun run typecheck",
      },
      {
        key: "constraints",
        label: "改动约束",
        type: "select",
        options: [
          "最小改动修复，不做无关重构，修复后跑对应测试验证",
          "先给出根因分析与方案再动手修改",
          "保留现有对外接口与行为兼容",
        ],
        defaultValue: "最小改动修复，不做无关重构，修复后跑对应测试验证",
      },
    ],
    template:
      "请排查并修复以下问题：\n\n## 现象与日志\n{{symptom}}\n\n## 复现方式\n{{repro}}\n\n## 改动约束\n{{constraints}}\n\n请先定位真实根因，再实施修复并运行验证。",
  },
  {
    id: "builtin-arch-compare",
    name: "架构方案对比",
    category: "架构与设计",
    description: "结合项目约束与参考实现，给出可落地的方案对比与选型。",
    builtin: true,
    mode: "plan",
    fields: [
      {
        key: "background",
        label: "需求背景与目标",
        type: "textarea",
        placeholder: "描述需要解决的问题、核心场景与预期收益…",
        required: true,
      },
      {
        key: "constraints",
        label: "关键约束条件",
        type: "text",
        placeholder: "例如：低延迟、兼容离线运行、零额外运行时依赖",
      },
      {
        key: "refs",
        label: "参考项目 / 现有模块",
        type: "text",
        placeholder: "例如：OpenCode, jcode, 或仓库内 src/ports.rs",
      },
    ],
    template:
      "请针对以下需求进行架构方案设计与对比：\n- 需求背景：{{background}}\n- 约束条件：{{constraints}}\n- 参考项目/模块：{{refs}}\n\n请比较 2–3 个可行方案的适用条件、数据流与取舍，并给出推荐的最简落地方案。",
  },
  {
    id: "builtin-research",
    name: "科研 / 技术调研",
    category: "研究与阅读",
    description: "系统调研技术路线、源码实现或论文方法，可联动已安装 Skill。",
    builtin: true,
    fields: [
      {
        key: "topic",
        label: "调研主题",
        type: "text",
        placeholder: "例如：Rust 异步工作窃取调度器设计 / 3D Gaussian Splatting 压缩",
        required: true,
      },
      {
        key: "questions",
        label: "重点问题",
        type: "textarea",
        placeholder: "列出最想搞清楚的 2–4 个关键问题…",
      },
      {
        key: "format",
        label: "输出格式",
        type: "select",
        options: [
          "结论先行 + 方案对比表 + 关键源码/文献引用",
          "分步原理解析 + 可运行最小验证思路",
          "精简备忘录（重点列取舍与坑点）",
        ],
        defaultValue: "结论先行 + 方案对比表 + 关键源码/文献引用",
      },
      {
        key: "skill",
        label: "绑定 Skill（可选）",
        type: "select",
        options: ["无"],
        defaultValue: "无",
      },
    ],
    template:
      "{{skill_prefix}}请围绕「{{topic}}」开展技术调研。\n\n## 重点关注问题\n{{questions}}\n\n## 输出格式\n{{format}}",
  },
];

type Recipe = [category: string, name: string, template: string, alsoIn?: string];
const catalog: Recipe[] = [
  ["提示词设计", "提示词优化器", enhancerTemplate],
  ["工程开发", "记录设计取舍与备选方案", decisionRule, "架构与设计"],
  [
    "提示词设计",
    "从好样例提炼模板",
    "阅读 {{输入和理想输出样例}}，为 {{同类任务}} 写一份可复用提示词。提取跨样例都成立的选择规则、格式和限制。将每次变化的值写成双花括号变量，样例里的专名和数字不得成为默认值。挑两个差异大的短例说明边界。只输出模板正文。",
  ],
  [
    "提示词设计",
    "用失败案例修订提示词",
    "对照原提示词、失败案例和期望结果，找出导致偏差的最小歧义。只改相关指令，保留原有变量和已满足的约束。交付完整修订版，再给一条旧例回归检查和一个能暴露过度修正的新例。不要声称已运行这些检查。\n原提示词\n{{原始提示词}}\n实际输出\n{{失败案例}}\n期望输出\n{{期望结果}}",
  ],
  [
    "提示词设计",
    "提示词验收用例",
    "为下面的提示词设计一组互不重复的测试输入，覆盖常规、缺字段、约束冲突和容易误解的边界。逐项列出可从输出直接核对的通过条件、不可接受的结果和验证依据。留一个未出现在示例里的输入作盲测。\n{{原始提示词}}\n必须满足\n{{验收标准}}",
  ],
  [
    "提示词设计",
    "两版提示词盲评",
    "用 {{验收标准}} 逐项比较同一批输入的两组匿名输出。先列确凿错误与证据，再按样例给出胜负或平局。交换两组顺序复核争议项，标出仍缺证据的判断。最后只建议一处最值得验证的修改。\n{{输入与两组输出样例}}",
  ],
  [
    "提示词设计",
    "结构化提取指令",
    "为 {{使用场景}} 写一份提取信息的提示词。按 {{字段和类型列表}} 定义输出对象、缺失值和多值规则。每条记录保留原文证据，不从示例补造数值。提供一个完整和一个缺字段的输入输出样例，输出必须可由 JSON 解析器读取。\n参考材料\n{{原文}}",
  ],
  [
    "Bot 协作",
    "编写 Bot 长期职责",
    "将 {{职责描述}} 写成能反复使用的 Bot 指令。明确触发条件、数据来源、执行步骤、交付对象与结束条件。把 {{权限和限制}} 写成具体可判断的边界。遇到重复任务时说明如何识别已有结果，缺少关键数据时说明要记录什么。只输出长期指令。",
    "Agent 工作流",
  ],
  [
    "Bot 协作",
    "交接与复核",
    "根据 {{任务材料}} 给接手的 Bot 写交接说明。列出已经核实的事实和位置、已尝试且失败的做法、剩余工作与验收标准。另给复核方一项能推翻结论的独立检查。将可能过期的状态标注时间。",
    "Agent 工作流",
  ],
  [
    "汇报与沟通",
    "工作日报",
    "根据 {{项目或会话范围}} 在 {{日期}} 的原始提问、交付和验证结果，为 {{读者}} 整理日报。先列可验收成果，再写进行中的任务、阻塞和明日第一步。相同事件去重，每项附会话或提交依据。不要用工具调用次数代表产出。",
  ],
  [
    "汇报与沟通",
    "项目周报",
    "复盘 {{统计周期}} 内 {{项目}} 的进度，对照 {{本周目标}} 标出兑现、延期、取消及原因。用一张表列本周变化、证据、影响和下一步，末尾列需要决策的事项。",
  ],
  [
    "汇报与沟通",
    "会议纪要",
    "阅读 {{会议材料}}，按议题梳理决定及理由、未决分歧、行动项、负责人和期限。标出原文位置，未给出的负责人或日期留空，生成给 {{接收人}} 的简洁版本。",
  ],
  [
    "汇报与沟通",
    "交接说明",
    "把 {{当前工作}} 交接给 {{接手对象}}。包含目标、已修改位置、测试命令和结果、尚未覆盖的风险、继续工作的第一条命令。核对当前分支与实际文件后再写。",
    "任务与知识",
  ],
  [
    "汇报与沟通",
    "邮件草稿",
    "给 {{收件人}} 起草关于 {{主题}} 的邮件。依据 {{材料}} 先说明要对方做的决定，再列依据和截止日期。提供简短标题与正文。",
  ],
  [
    "汇报与沟通",
    "双语润色",
    "将 {{原文}} 改写为面向 {{目标读者}} 的 {{语言}} 文本。保留专名、数据和语义，另列有歧义的术语和你的处理理由。",
  ],
  [
    "研究与阅读",
    "论文精读",
    "用 praxis.documents 读取 {{论文路径}}，围绕 {{研究问题}} 搜索并核对原文和图表。说明问题、方法、关键假设、公平基线、证据和局限。每个量化结论附页码与表号，扫描页用 pdf_render 检查。",
  ],
  [
    "研究与阅读",
    "多篇论文对比",
    "逐篇阅读 {{文献列表}}，按 {{评价维度}} 建证据表，列数据集、训练预算、硬件、指标定义、结果和来源页码。区分没有报告和没有做，标注不能直接比较的行。",
  ],
  [
    "研究与阅读",
    "复现实验",
    "根据 {{论文和代码}} 复现 {{表格或指标}}。先固定基线、种子、容差和数据切分，记录环境与命令，逐项解释差异，保留失败结果。",
    "测试与 CI",
  ],
  [
    "研究与阅读",
    "图表核验",
    "在 {{文件路径}} 找到 {{图号或关键词}}，核对坐标、单位、样本数、误差线、趋势及文字结论，给出页码和可验证的修正。",
  ],
  [
    "研究与阅读",
    "研究假设",
    "针对 {{现象}} 和 {{已有证据}}，提出三个可区分的解释，分别列预测、反例、最小验证、停止条件和潜在混淆因素。",
  ],
  [
    "研究与阅读",
    "学习路线",
    "按 {{现有基础}} 和 {{时间预算}} 为 {{主题}} 编排学习路径。每阶段给一份阅读材料、一个动手练习、一项独立验收和常见误区。",
  ],
  [
    "文件与数据",
    "Excel 对账",
    "用 praxis.documents.excel_read 读取 {{表格路径}}，以 {{关联键}} 对齐 {{工作表与范围}}。检查键重复、空值、单位和口径，输出包含源行号、差额、原因与汇总的独立 XLSX。",
  ],
  [
    "文件与数据",
    "Word 报告",
    "从 {{材料}} 提取事实，为 {{读者}} 生成 {{输出文件名}}.docx。按摘要、证据表、问题与建议排版。用 word_read 回读核对标题、数据及来源。",
    "文档与讲解",
  ],
  [
    "文件与数据",
    "制作演示文稿",
    "把 {{材料}} 整理成面向 {{听众}} 的 {{页数}} 页可编辑 PPTX。每页一个结论、支撑证据、讲者备注。用 slides_read 核对顺序与备注。",
  ],
  [
    "文件与数据",
    "PDF 证据摘录",
    "用 pdf_search 在 {{PDF 路径}} 检索 {{检索词}}，逐页回读上下文，标注原始页码、短引文、结论及相反证据。",
  ],
  [
    "文件与数据",
    "Markdown 排版",
    "将 {{Markdown 路径}} 用 praxis.documents 转为 {{输出格式}}，保留标题、段落、表格与代码。检查中文排版、表格内容和首尾页。",
    "文档与讲解",
  ],
  [
    "文件与数据",
    "数据质量检查",
    "分析 {{数据文件}} 中的 {{关键字段}}。列出类型异常、缺失分布、重复记录与离群样本，按影响排序，给出修复前后的行数核对。",
  ],
  [
    "可视化",
    "HTML 对比页",
    "用 praxis.documents.answer_html 把 {{比较对象}} 按 {{评价标准}} 制成离线单页。选 compare 布局，先说结论，再用指标、证据和详细限制呈现，缺失数据标记未知。",
    "原型与交互",
  ],
  [
    "可视化",
    "HTML 时间线",
    "从 {{事件来源}} 整理 {{时间范围}} 的转折点、决定和结果，按绝对时间排序，生成 timeline 布局的离线 HTML，保留来源位置。",
  ],
  [
    "可视化",
    "解释一条调用链",
    "从 {{入口}} 沿 {{关键行为}} 的真实调用路径读到数据落点。用 flow 和 steps 生成 blueprint 主题 HTML，列关键文件行号、状态变化及异常分支。",
    "文档与讲解",
  ],
  [
    "可视化",
    "数据概览页",
    "根据 {{数据源}} 和 {{指标口径}} 生成 dashboard 布局的离线 HTML。用 metrics 展示关键值，bars 展示比较，附时间范围、单位、样本量和局限。",
  ],
  [
    "工程开发",
    "实现功能",
    "在 {{模块}} 实现 {{需求}}，验收条件为 {{验收条件}}。追踪现有调用路径并复用已有接口，覆盖关键边界，运行相关测试，说明改动和剩余限制。",
  ],
  [
    "工程开发",
    "性能剖析",
    "测量 {{关键路径}} 在 {{负载}} 下的耗时、吞吐和峰值内存，先固定基线和统计口径，再定位热点并验证改动，报告原始数据。",
    "性能优化",
  ],
  [
    "工程开发",
    "补回归测试",
    "为 {{故障描述}} 在 {{模块}} 增加最小回归。先复现旧行为，再验证修复，确保测试不依赖真实网络、共享状态或固定睡眠。",
    "测试与 CI",
  ],
  [
    "工程开发",
    "接口设计",
    "为 {{功能}} 设计供 {{调用方}} 使用的接口。给出最小调用示例、输入输出、失败语义、权限边界和迁移步骤，并核对现有约定。",
    "架构与设计",
  ],
  [
    "工程开发",
    "发布说明",
    "逐项核对 {{提交范围}} 的用户可见变化、配置差异、迁移和已知问题，撰写 {{版本}} 的升级说明，附行为验证方法。",
    "文档与讲解",
  ],
  [
    "工程开发",
    "日志定位",
    "从 {{日志路径}} 追踪 {{故障时间段}}。关联请求、会话和错误码，给出时间线、首个异常、影响、最小复现和待验证事项。",
    "排错与复盘",
  ],
  [
    "任务与知识",
    "拆分共享任务",
    "把 {{目标}} 拆成可以独立验收的子任务。先检查 praxis.tasks.list() 去重，再创建父子任务，按 {{分工与期限}} 设负责人和时间，返回任务编号、依赖、交付标准。",
    "需求与规划",
  ],
  [
    "任务与知识",
    "认领并完成",
    "读取共享任务 #{{任务编号}} 和子任务，核对范围，以当前会话认领。完成后按 {{验收标准}} 验证，回填结果、证据或阻塞原因。",
  ],
  [
    "任务与知识",
    "历史决策追溯",
    "在 {{项目或会话}} 查找 {{决定}} 的最初提问、替代方案和最终依据。沿 history.around 追踪原始事件及修改关系，列出结论是否仍然有效。",
  ],
  [
    "任务与知识",
    "沉淀团队经验",
    "对 {{已完成工作}} 查找已有记忆和论坛讨论，整理问题、触发条件、根因、解决步骤、验证与限制。生成适用于 {{复用场景}} 的经验条目，去除私密内容。",
  ],
];
const collections = [
  { name: "从业者提示词", items: practitioners },
  { name: "提问与追问", items: asking },
];

export const library: PromptAppRecipe[] = [
  ...BUILTIN_RECIPES,
  ...catalog.map(([category, name, template, alsoIn]) => ({
    id: `library-${name}`,
    builtin: true,
    category,
    alsoIn,
    author: template === decisionRule ? "Thariq Shihipar" : undefined,
    name,
    template,
    description:
      template === enhancerTemplate
        ? "保留原意，补清楚执行时容易误解的地方。"
        : template === decisionRule
          ? "追加到草稿，要求实施者边做边记，最后列出你没指定的设计决定和考虑过的其他选项。"
          : template.replaceAll(/[{}]/g, ""),
    fields: inferFields(template),
  })),
  ...collections.flatMap(({ name: collection, items }) =>
    items.map((item) => ({
      ...item,
      id: `library-${item.name}`,
      builtin: true,
      collection,
      fields: inferFields(item.template),
    })),
  ),
];

export function recipeCategories(recipe: PromptAppRecipe) {
  const main = recipe.category || "未分类";
  return recipe.alsoIn ? [main, recipe.alsoIn] : [main];
}

export const templateCategories = [...new Set(library.flatMap(recipeCategories))];

export function recipeSource(recipe: PromptAppRecipe) {
  return recipe.collection ?? (recipe.builtin ? "常用模板" : "我的模板");
}

export function templateParts(template: string) {
  return template
    .split(/(\{\{[^{}\r\n]+\}\})/gu)
    .filter(Boolean)
    .map((text) => ({
      text,
      key: text.startsWith("{{") && text.endsWith("}}") ? text.slice(2, -2).trim() : "",
    }));
}
export function inferFields(template: string) {
  const names = new Set(
    templateParts(template)
      .map((p) => p.key)
      .filter(Boolean),
  );
  names.delete("skill_prefix");
  return [...names].map((key) => ({
    key,
    label: key,
    required: true,
    type: /材料|列表|原文|描述|条件|标准|需求|口径|证据|提示词|样例|案例|期望结果|限制/.test(key)
      ? ("textarea" as const)
      : ("text" as const),
  }));
}
